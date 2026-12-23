use super::*;

fn question_for_me(app: &mut App, id: i64, body: &str) -> usize {
    app.posted(crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.entries.len() - 1
}

/// The toast of a message has Open (#22802): its click opens My messages
/// on that message's conversation, found by its serial, so a newer
/// message or a cut of the stream after the frame opens no other one.
#[test]
fn a_messages_toast_opens_its_own_conversation() {
    use serde_json::json;
    use tern_sdk::reconcile::Doc;

    for case in ["newer", "cut", "replaced"] {
        let mut app = app();
        app.input.set("half a draft".into());
        let first = question_for_me(&mut app, 1, "which way?");
        let serial = app.entries[first].serial;
        let view = app.view();
        let doc = Doc::from_view(view.clone()).unwrap();
        let toast = doc.regions()[1].as_ref().unwrap().children().iter().find(|n| n.kind() == "toast").unwrap();
        assert_eq!(toast.id(), format!("dock.toast{serial}"));
        assert_eq!((&toast.props()["action"], &toast.props()["label"]), (&json!("open"), &json!("Open")));
        let click = format!("\x1b_tsp;e;{}\x1b\\", json!({"ev":"action","sf":"s1","id":toast.id(),"act":"open"})).into_bytes();
        let mut session = Session::with_terminal(Fake(Default::default(), vec![click]), Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, view).unwrap();
        // after the frame: a newer message, the stream cut past the first,
        // or a newer message's toast drawn in its place
        let newer = question_for_me(&mut app, 2, "and now?");
        match case {
            "cut" => app.drop_oldest(first + 1),
            "replaced" => {
                session.render(sf, app.view()).unwrap();
                let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("a route for a gone toast") };
                let mut visible = true;
                app.terminal_event(event, session.surface_id(sf), &mut visible);
                assert!(app.surface.discarded_entry_actions.contains(&("open", serial)));
                assert!(app.panel.is_none() && app.reading.is_none());
                continue;
            }
            _ => {}
        }
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for Open") };
        app.on_msg(msg);
        if case == "cut" {
            assert!(app.panel.is_none() && app.reading.is_none());
            assert_eq!(app.input.text(), "half a draft");
            continue;
        }
        assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(first));
        // it is read; the newer one is not; the draft waits aside
        assert_eq!(app.unread, [newer]);
        assert!(app.input.is_empty());
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "half a draft");
    }
}

/// Open is drawn only where it can open: not over a reply or a review
/// note half written, which it would send elsewhere or lose (#22821).
#[test]
fn open_is_not_offered_over_a_reply_or_a_note_half_written() {
    let mut app = app();
    let first = question_for_me(&mut app, 1, "which way?");
    app.on_msg(Msg::Inbox);
    app.read(Some(first));
    app.input.set("half a reply".into());
    let second = question_for_me(&mut app, 2, "and now?");
    let toast = |app: &App| app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "toast").map(|n| n.props().clone()).unwrap();
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(app.entries[second].serial, EntryAction::Open));
    assert_eq!((app.reading, app.input.text()), (Some(first), "half a reply"));
    assert_eq!(app.unread, [second]);
    // an empty reply: Open goes to the other conversation, the draft kept aside
    app.input.set(String::new());
    assert_eq!(toast(&app)["action"], "open");
    app.on_msg(Msg::Entry(app.entries[second].serial, EntryAction::Open));
    assert_eq!(app.reading, Some(second));
    assert!(app.unread.is_empty());
    // a note half written in the Plan or Diff panel
    let mut app = self::app();
    app.input.set("the draft".into());
    let third = question_for_me(&mut app, 3, "a third?");
    app.noting = Some((7, app.input.take()));
    app.panel = Some((Panel::Diff, 0));
    app.input.set("half a note".into());
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(app.entries[third].serial, EntryAction::Open));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.input.text() == "half a note");
    // an empty note: Open takes it down, the draft it held set aside
    app.input.set(String::new());
    app.on_msg(Msg::Entry(app.entries[third].serial, EntryAction::Open));
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(third) && app.noting.is_none());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "the draft");

    // An empty plan note can hide a conversation draft. Do not take it to
    // another thread, or lose it while opening that thread.
    app.read(Some(third));
    app.input.set("reply to the third".into());
    let fourth = question_for_me(&mut app, 4, "a fourth?");
    let fourth_serial = app.entries[fourth].serial;
    app.on_msg(Msg::Plan(third));
    app.on_msg(Msg::PlanLine(0));
    assert!(app.input.is_empty() && toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    app.on_msg(Msg::ClosePanel);
    assert_eq!((app.reading, app.input.text()), (Some(third), "reply to the third"));
    // The task verdict uses the group composer. Clearing its prefix does
    // not close the verdict or permit the toast to replace the editor.
    app.on_msg(Msg::Review(42, "ok".into()));
    app.input.clear();
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.reading, app.input.text()), (Some(third), "reply to the third"));
    app.input.clear();
    app.on_msg(Msg::Plan(third));
    app.on_msg(Msg::PlanLine(0));
    assert_eq!(toast(&app)["action"], "open");
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    assert_eq!(app.reading, Some(fourth));
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "the draft");
}

fn tern_shows(app: &mut App, shown: bool, visible: &mut bool) {
    let event = serde_json::json!({"ev":"visible","sf":"s1","visible":shown});
    app.terminal_event(tern_sdk::Event::decode(event.as_object().unwrap().clone()), "s1", visible);
}

/// A message that came while Tern hid the pane opens in the first frame
/// after Tern shows it again, the newest of them; the others stay unread
/// (#22802). Not one that came while shown, not twice, and not over a
/// draft, a panel or an ask.
#[test]
fn a_message_while_hidden_opens_when_the_pane_shows_again() {
    let mut app = app();
    let mut visible = true;
    let before = question_for_me(&mut app, 1, "while shown");
    tern_shows(&mut app, false, &mut visible);
    tern_shows(&mut app, true, &mut visible);
    app.open_returned(None);
    assert!(app.panel.is_none() && app.reading.is_none());
    tern_shows(&mut app, false, &mut visible);
    let older = question_for_me(&mut app, 2, "while hidden");
    let newest = question_for_me(&mut app, 3, "the newest");
    tern_shows(&mut app, true, &mut visible);
    // read only in the frame that draws it
    assert!(app.reading.is_none() && app.unread.contains(&newest));
    app.open_returned(None);
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(newest));
    assert_eq!(app.unread, [before, older]);
    // back to the list and closed: hidden and shown again, nothing new opens
    app.on_msg(Msg::Read(None));
    app.on_msg(Msg::Inbox);
    tern_shows(&mut app, false, &mut visible);
    tern_shows(&mut app, true, &mut visible);
    app.open_returned(None);
    assert!(app.panel.is_none() && app.reading.is_none());

    for left in ["draft", "panel", "ask", "closing"] {
        let mut app = self::app();
        let mut visible = true;
        tern_shows(&mut app, false, &mut visible);
        let message = question_for_me(&mut app, 4, "while hidden");
        match left {
            "draft" => app.input.set("half a draft".into()),
            "panel" => app.panel = Some((Panel::Keys, 0)),
            "ask" => drop(decision_ask(&mut app, "ask")),
            _ => app.ask_to_close(),
        }
        assert!(app.hidden_question(Some(message)).is_none(), "{left}");
        tern_shows(&mut app, true, &mut visible);
        app.open_returned(None);
        assert!(app.reading.is_none() && app.unread.contains(&message), "{left}");
        assert!(app.panel.map(|(p, _)| p) != Some(Panel::Inbox), "{left}");
    }
}

/// The tab's system notice clicked: what its status told of shows, in the
/// status's order, with a draft or a panel open too; nothing is answered.
#[test]
fn a_clicked_system_notice_shows_what_the_status_told_of() {
    let returned = |app: &mut App, covered: bool| {
        let event = serde_json::json!({"ev":"returned","covered":covered});
        app.tsp_input(Input::Event(tern_sdk::Event::decode(event.as_object().unwrap().clone())), "s1", &mut true)
    };
    // a message opens over a draft, the draft set aside
    let mut app = app();
    let message = question_for_me(&mut app, 1, "the report?");
    app.input.set("half a draft".into());
    let fx = returned(&mut app, false);
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(message) && fx.caret.is_some());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "half a draft");

    // a turn failure before the message: its line is revealed
    let mut app = self::app();
    question_for_me(&mut app, 2, "the report?");
    let failure = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), "This local fixture failed.".into());
    app.surface.unseen_failures.insert(0, (failure, "See the error in the transcript."));
    let fx = returned(&mut app, false);
    assert_eq!(fx.reveal, Some(app.entries[failure].serial));
    assert!(app.reading.is_none());

    // an ask is in the dock: a covering side sheet closes, one beside stays
    for covered in [false, true] {
        let mut app = self::app();
        let answer = decision_ask(&mut app, "ask");
        app.panel = Some((Panel::Tasks, 0));
        returned(&mut app, covered);
        assert_eq!(app.panel.is_none(), covered);
        assert!(answer.try_recv().is_err() && !app.asks.is_empty());
    }
}

/// Tern brings a waiting program to the middle of the tab the person is in
/// and takes it back once it no longer waits (#22912). A message read
/// there keeps collab's wait, with the same text, while its conversation
/// shows: typing, scrolling or a click keep it; a reply, Back, ×, Esc,
/// Another panel or the pane hidden ends it.
#[test]
fn a_message_read_in_tern_waits_until_it_is_answered_or_left() {
    let status = |app: &mut App, msg: &mut crate::app::startup::StatusMsg| {
        let mut out = String::new();
        app.program_status(&mut out, msg);
        out
    };
    let opened = |tern: bool| {
        let mut app = app();
        app.tern = tern;
        let mut msg = crate::app::startup::StatusMsg::default();
        let i = question_for_me(&mut app, 1, "which lexer?");
        let waiting = status(&mut app, &mut msg);
        assert!(waiting.starts_with("\x1b]7501;state=blocked:kind=question:"), "{waiting:?}");
        app.open_message(i);
        // read as before: off the list and the count
        assert!(app.unread.is_empty() && app.inbox().iter().all(|row| !row.3));
        (app, msg, waiting, i)
    };
    let (mut app, mut msg, waiting, _) = opened(true);
    assert_eq!(status(&mut app, &mut msg), waiting);
    for c in "half a reply".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.panel = Some((Panel::Inbox, 3));
    app.on_msg(Msg::Focus);
    assert_eq!(status(&mut app, &mut msg), waiting);
    // an ask outranks it for a while; answered, the wait comes back
    let ask = app.entry("bob", Some(1), Kind::Ask(AskState::Pending), "Bash cargo test".into(), String::new());
    app.asks.push_back(ask);
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
    app.asks.clear();
    assert_eq!(status(&mut app, &mut msg), waiting);
    assert_eq!(app.input.text(), "half a reply");
    // a new message comes as today, and outranks the one read
    let newer = question_for_me(&mut app, 2, "and the parser?");
    let told = status(&mut app, &mut msg);
    assert!(told.starts_with("\x1b]7501;state=blocked:kind=question:") && told != waiting && msg.text.contains("parser"), "{told:?}");
    app.read(Some(newer));
    assert_eq!(status(&mut app, &mut msg), told);
    // the reply sent: Tern may take the window back
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"));

    let mut visible = true;
    for leave in ["back", "close", "esc", "stream", "panel", "hidden"] {
        let (mut app, mut msg, waiting, i) = opened(true);
        assert_eq!(status(&mut app, &mut msg), waiting, "{leave}");
        match leave {
            "back" => drop(app.on_msg(Msg::Read(None))),
            "close" => drop(app.on_msg(Msg::Inbox)),
            "esc" => drop(app.tern_key(KeyEvent::from(KeyCode::Esc))),
            "stream" => app.goto(i),
            "panel" => drop(app.on_msg(Msg::Keys)),
            _ => tern_shows(&mut app, false, &mut visible),
        }
        let out = status(&mut app, &mut msg);
        assert!(out.starts_with("\x1b]7501;state=idle:"), "{leave}: {out:?}");
        // and opened again, read: no wait comes back
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(i));
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"), "{leave}");
        visible = true;
    }

    // the terminal front end: read is no longer waited for
    let (mut app, mut msg, _, _) = opened(false);
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"));

    // a plan for the person (#22919): it waits while open, as before;
    // its verdict is the answer and lets the window go, unless another
    // message still waits
    for other in [false, true] {
        let mut app = self::app();
        app.tern = true;
        let mut msg = crate::app::startup::StatusMsg::default();
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, true);
        app.unread.push(plan);
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
        app.open_message(plan);
        assert!(app.unread.is_empty());
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
        let waits = other.then(|| question_for_me(&mut app, 2, "and the parser?"));
        // Approve answers from the Plan panel over the conversation, then
        // My messages shows it again
        app.open_plan(plan);
        app.read_plan_verdict(7);
        app.panel = Some((Panel::Inbox, 0));
        assert_eq!(app.reading, Some(plan));
        let out = status(&mut app, &mut msg);
        let want = if waits.is_some() { "\x1b]7501;state=blocked:kind=question:" } else { "\x1b]7501;state=idle:" };
        assert!(out.starts_with(want), "{other}: {out:?}");
    }
}

/// Shared input for the three Tern style scenes and their frame measurements.
#[test]
#[ignore = "run in a Tern pane, or measure on a quiet core"]
fn native_styles_scene_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let names = ["ann", "bob", "claude", "clara", "release-reviewer"];
    let mut app = App::offline(&names);
    app.tern = true;
    match std::env::var("COLLAB_SCENE").as_deref() {
        Ok("activity") => {
            for slot in 0..9 {
                for (member, who) in names.into_iter().enumerate() {
                    for _ in 0..(slot + member) % 4 {
                        let n = app.entry(who, Some(member), Kind::Tool(ToolState::Ok), "Bash: check the fixture".into(), String::new());
                        app.entries[n].at = format!("{:02}:{:02}", 14 + slot / 6, slot % 6 * 10);
                    }
                }
            }
            app.open_spend();
        }
        Ok("addressed") => {
            app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
            for (to_me, unread, text) in [
                (true, false, "@robin, the first check passed.\nThe new fixture covers the previous failure."),
                (false, false, "@ann, can you run the same check?"),
                (true, true, "@robin, the second check passed too."),
            ] {
                let n = app.entry("bob", Some(1), Kind::Post { to_me }, format!("[finding] {text}"), String::new());
                if unread {
                    app.unread.push(n);
                }
            }
        }
        _ => app.info("collab for /r. Members: @ann, @bob, @release-reviewer.".into()),
    }
    if let Ok(loops) = std::env::var("COLLAB_BENCH_LOOPS") {
        app.surface.logo = Some("a".repeat(64));
        let frame = || drop(std::hint::black_box(app.view()));
        frame();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..loops.parse::<usize>().unwrap() {
            frame();
        }
        let elapsed = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn tern_composer_sends_to_the_group_with_the_inbox_list_open() {
    for stale_frame in [true, false] {
        let mut app = app();
        app.tern = true;
        app.posted(crate::runtime::hub::Posted {
            id: 1,
            author: "alice".into(),
            kind: "finding".into(),
            body: "Reading the example".into(),
            mentions: vec![app.opts.human.clone()],
            about: Default::default(),
        });
        assert!(!app.inbox().is_empty());
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        if !stale_frame {
            app.on_msg(Msg::Inbox);
        }
        let event = serde_json::json!({"ev":"send", "sf":"s1", "id":EDITOR, "text":"A message for the group"});
        let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        if stale_frame {
            app.on_msg(Msg::Inbox);
        }

        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer submit") };
        app.on_msg(msg);

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["A message for the group"], "stale frame: {stale_frame}");
        assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading.is_none());
        assert!(app.input.is_empty() && app.surface.draft.is_none());
    }
}

#[test]
fn tern_composer_submit_does_not_act_on_a_panel() {
    for (name, panel) in
        [("tasks", Panel::Tasks), ("members", Panel::Members), ("diff", Panel::Diff), ("plan", Panel::Plan), ("branch", Panel::Branch), ("spend", Panel::Spend)]
    {
        let mut app = app();
        app.tern = true;
        app.panel = Some((panel, 2));
        if matches!(panel, Panel::Diff | Panel::Plan | Panel::Branch) {
            app.noting = Some((3, "Saved group draft".into()));
            app.input.set("Unsent review note".into());
        }
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);

        app.on_msg(Msg::ComposerSend("Group message".into(), None));

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["Group message"], "{name}");
        assert!(app.panel == Some((panel, 2)), "{name}");
        if matches!(panel, Panel::Diff | Panel::Plan | Panel::Branch) {
            assert_eq!(app.noting, Some((3, "Saved group draft".into())), "{name}");
            assert_eq!(app.input.text(), "Unsent review note", "{name}");
        } else {
            assert!(app.input.is_empty(), "{name}");
        }
    }

    let mut app = app();
    app.tern = true;
    app.panel = Some((Panel::Tasks, 0));
    app.input.set("From the Send button".into());
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    app.on_msg(Msg::Submit(None));
    assert_eq!(rx.try_recv().unwrap().body, "From the Send button");
    assert!(app.panel == Some((Panel::Tasks, 0)));
}

#[test]
fn tern_composer_sends_to_the_group_with_an_inbox_failure_open() {
    for button in [true, false] {
        let mut app = app();
        app.tern = true;
        app.entry("alice", Some(0), Kind::Error, "A failed turn".into(), String::new());
        let failure = app.entries.len() - 1;
        app.input.set("Saved group draft".into());
        app.on_msg(Msg::Inbox);
        app.on_msg(Msg::Read(Some(failure)));
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        app.input.set("Group message".into());

        app.on_msg(if button { Msg::Submit(None) } else { Msg::ComposerSend("Group message".into(), None) });

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["Group message"], "button: {button}");
        assert!(app.input.is_empty(), "button: {button}");
        assert_eq!(app.reading, Some(failure));
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "Saved group draft");
    }
}

#[test]
fn tern_send_without_an_editor_id_keeps_the_draft() {
    let mut app = app();
    app.tern = true;
    app.on_msg(Msg::Inbox);
    app.input.set("Keep the group draft".into());
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"send","sf":"s1","text":"Keep the group draft"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec()]);
    let mut session = Session::<Msg>::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    assert!(!matches!(session.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(..) | Input::Key(_))));
    assert_eq!(app.input.text(), "Keep the group draft");
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading.is_none());
}

#[test]
fn tern_group_and_reply_editors_keep_their_own_targets() {
    let mut app = app();
    app.tern = true;
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "alice".into(),
        kind: "finding".into(),
        body: "Needs a reply".into(),
        mentions: vec![app.opts.human.clone()],
        about: Default::default(),
    });
    app.input.set("Group draft".into());
    app.on_msg(Msg::Inbox);
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    app.input.set("Unsent reply draft".into());
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);

    let events: Vec<_> = [(EDITOR, "Group message"), (REPLY, "Thread reply")]
        .into_iter()
        .map(|(id, text)| {
            let event = serde_json::json!({"ev":"send", "sf":"s1", "id":id, "text":text});
            format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()
        })
        .collect();
    let fake = Fake(Default::default(), events);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer submit") };
    app.on_msg(msg);
    assert_eq!(rx.try_recv().unwrap().body, "Group message");
    assert_eq!(app.input.text(), "Unsent reply draft");
    assert!(app.reading.is_some());
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no reply submit") };
    app.on_msg(msg);
    assert_eq!(rx.try_recv().unwrap().body, "@alice re #1 (\"Needs a reply\"): Thread reply");
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "Group draft");
}

#[test]
fn tern_inbox_is_md_without_a_width_button_and_keeps_the_thread_and_drafts() {
    assert!(super::super::transcript::phone(55));
    assert!(!super::super::transcript::phone(56));
    let mut app = app();
    app.tern = true;
    let table = "| Module | Provider |\n| --- | --- |\n| Terminal | Tern |";
    for (id, body) in [(1, "Short".into()), (2, format!("@bob re #1: {table}"))] {
        app.posted(crate::runtime::hub::Posted {
            id,
            author: "bob".into(),
            kind: "answer".into(),
            body,
            mentions: vec![app.opts.human.clone()],
            about: Default::default(),
        });
    }
    app.input.set("Group draft".into());
    app.surface.cols = 150;
    app.on_msg(Msg::Inbox);
    let inbox = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(inbox(&app)["p"]["size"], "md");
    assert_eq!(inbox(&app)["p"]["head"], "My messages");
    assert!(inbox(&app)["p"]["modal"].is_null());
    // the head keeps Close and no width button, at every width
    for cols in [47, 56, 95, 150] {
        app.surface.cols = cols;
        let panel = inbox(&app);
        assert_eq!(panel["p"]["size"], "md", "at {cols} columns");
        let end = keyed(&panel, "end");
        assert_eq!(keyed(end, "x")["p"]["key"], "x", "at {cols} columns");
        assert!(keyed(end, "width").is_null(), "at {cols} columns");
    }
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Inbox);
    assert_eq!(inbox(&app)["p"]["size"], "md");
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    let thread = inbox(&app);
    assert_eq!(thread["p"]["head"], "@bob");
    let stream = keyed(&thread, "thread");
    assert_eq!(stream["p"]["gap"], "sm");
    let posts = &stream["c"];
    // in the md panel each member post takes the line, not a bubble's ~78%
    assert_eq!((&posts[0]["p"]["variant"], &posts[1]["p"]["variant"]), (&"auto".into(), &"auto".into()));
    assert_eq!(posts[1]["p"]["actions"][0]["act"], "copy");
    assert_eq!(keyed(&posts[1], "t")["p"]["text"], table);
    assert!(keyed(keyed(&thread, "end"), "width").is_null());
    app.tern_key(KeyEvent::from(KeyCode::Esc));
    assert!(app.reading.is_none() && app.panel.is_some());
    assert_eq!(app.input.text(), "Group draft");
}

#[test]
fn image_pastes_keep_their_paths_through_the_inbox_and_recall() {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut app = app();
    app.tern = true;
    app.agents[0].status = Status::Working;
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let mut full = Vec::new();
    for dir in &dirs {
        let image = dir.path().join("screen.png");
        std::fs::write(&image, b"png").unwrap();
        app.handle(Ev::Paste(image.display().to_string()));
        full.push(format!("[image: {} (open it with Read)]", image.display()));
    }
    let full = full.join("");
    app.surface.cols = 150;
    app.on_msg(Msg::Inbox);
    app.on_msg(Msg::ClosePanel);
    let draft = app.input.text().to_owned();
    assert_eq!(app.prepare_input(&draft), full);
    app.on_msg(Msg::ComposerSend(draft, None));
    let post = rx.try_recv().unwrap();
    assert_eq!(post.body, full);
    let id = post.id;
    app.posted(post);
    app.unsend(id);
    assert_eq!(app.input.text(), full);
    app.input.clear();
    assert!(app.recall(&KeyEvent::from(KeyCode::Up)));
    assert_eq!(app.input.text(), full);
}

#[test]
fn tern_inbox_keeps_the_caret_on_its_reply() {
    use tern_sdk::{reconcile::Doc, wire::Op};
    let mut app = app();
    app.tern = true;
    let post = |id, body: &str| crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "answer".into(),
        body: body.into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    };
    app.posted(post(1, "@robin which way?"));
    app.on_msg(Msg::Inbox);
    let i = app.inbox()[0].0;
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Enter)).caret, Some(REPLY));
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Esc)).caret, Some(EDITOR));
    assert_eq!(app.on_msg(Msg::Read(Some(i))).caret, Some(REPLY));
    assert_eq!(app.on_msg(Msg::Focus).caret, Some(REPLY));
    let dock = app.view().regions()[1].unwrap().to_json();
    let composer = keyed(&dock, "line");
    assert_eq!(keyed(composer, "ed")["p"]["readonly"], true);
    assert!(keyed(keyed(composer, "bar"), "send").is_null());
    app.remember_suggestion("bob", "either way", Instant::now());
    app.tern_key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "either way");

    let before = Doc::from_view(app.view()).unwrap();
    app.posted(post(2, "@robin re #1: any news?"));
    let after = Doc::from_view(app.view()).unwrap();
    // A new post changes the thread, not the focused editor's identity.
    assert_eq!(app.replying().unwrap().post, 2);
    assert!(
        !before
            .ops(&after, "s")
            .iter()
            .any(|op| matches!(op, Op::Del { id } if id == REPLY || REPLY.strip_prefix(id).is_some_and(|rest| rest.starts_with('.'))))
    );
    assert_eq!(app.input.text(), "either way");
    assert_eq!(app.on_msg(Msg::Read(None)).caret, Some(EDITOR));
}

#[test]
fn my_messages_in_tern_opens_on_its_first_row_and_keys_walk_the_list() {
    // The first row picked, ↑↓ PgUp PgDn move, Enter opens,
    // Esc is back on the row it opened
    let mut app = app();
    app.tern = true;
    for id in 1..=12 {
        let body = format!("@robin question {id}?");
        app.posted(crate::runtime::hub::Posted {
            id,
            author: "bob".into(),
            kind: "question".into(),
            body,
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }
    let picked = |app: &App| keyed(&app.view().regions()[2].unwrap().child_nodes()[0].to_json(), "posts")["p"]["selected"].clone();
    let row = |app: &App, n: usize| serde_json::json!(format!("layer.inbox.posts.{}", app.entries[app.inbox()[n].0].serial));
    let key = |app: &mut App, code: KeyCode| app.tern_key(KeyEvent::from(code));
    app.tern_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert_eq!(picked(&app), row(&app, 0));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Up);
    assert_eq!(picked(&app), row(&app, 1));
    key(&mut app, KeyCode::PageDown);
    assert_eq!(picked(&app), row(&app, 11));
    key(&mut app, KeyCode::PageUp);
    assert_eq!(picked(&app), row(&app, 1));
    // a draft is neither sent nor lost by Enter on the list
    app.input.set("draft".into());
    key(&mut app, KeyCode::Enter);
    let opened = app.inbox()[1].0;
    assert_eq!((app.reading, app.input.text()), (Some(opened), ""));
    key(&mut app, KeyCode::Esc);
    assert!(app.reading.is_none() && app.panel == Some((Panel::Inbox, 1)));
    assert_eq!((picked(&app), app.input.text()), (row(&app, 1), "draft"));
}

#[test]
fn the_toast_previews_the_answer_not_its_reply_head() {
    use super::super::inbox::preview_line;
    assert_eq!(preview_line("@robin re #10 (\"Make the new…\"): The preview is ready\nmore"), "The preview is ready");
    assert_eq!(preview_line("@robin re #10: **Done**, see below"), "**Done**, see below");
    assert_eq!(preview_line("\n## Result\nbody"), "Result");
    assert_eq!(preview_line("@robin re #10: | State | Result |\n|---|---|\n| a | b |\n\nAll green."), "All green.");
    assert_eq!(preview_line("@robin re #10:\n```sh\n$ cargo test\n```\nIt passes."), "It passes.");
    assert_eq!(preview_line("@robin re #10: | State |\n|---|"), "");
    // a head it does not know is text, and a post with no head keeps its first line
    assert_eq!(preview_line("@robin re ten: hi"), "@robin re ten: hi");
    assert_eq!(preview_line("@robin re #10 missing colon"), "@robin re #10 missing colon");
    assert_eq!(preview_line("| a | b |\nafter"), "| a | b |");
    // only a fence of the open one's mark and length closes it
    assert_eq!(preview_line("@robin re #10:\n~~~md\n```\nstill code\n~~~\nAfter the block."), "After the block.");
    assert_eq!(preview_line("@robin re #10:\n````\n```\ncode\n````\nDone."), "Done.");

    let mut app = app();
    let i = app.entry("robin", None, Kind::Post { to_me: true }, "@robin re #10: | State | Result |\n\nAll green.".into(), String::new());
    app.unread.push(i);
    let (at, head, line, tone, message) = app.toast().unwrap();
    assert_eq!((at, head.as_str(), line.as_str(), tone, message), (i, "@robin wrote to you", "All green.", "info", true));
}
