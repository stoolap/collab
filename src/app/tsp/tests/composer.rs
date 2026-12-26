use super::*;

#[test]
fn a_narrowed_stream_says_so_in_the_status_bar() {
    let mut app = app();
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().and_then(|c| c.iter().find(|s| s["p"]["key"] == "filter")).map(|s| {
            // its tone shows on its icon; a narrow bar drops it last
            assert_eq!((s["p"]["icon"].clone(), s["p"]["priority"].clone()), (serde_json::json!("funnel-x"), serde_json::json!(2)));
            s["p"]["text"].clone()
        })
    };
    assert_eq!(seg(&app), None);
    // one member's stream: the viewing header and tern's MAIN say it
    app.filter = Filter::Agent(0);
    assert_eq!(seg(&app), None);
    app.filter = Filter::Group;
    assert_eq!(seg(&app), Some(serde_json::json!("group only · click for all")));
}

#[test]
fn the_composer_has_omps_bar_its_branch_and_send_or_stop() {
    let mut app = app();
    app.head = "master".into();
    let bar = |app: &App| {
        let view = app.view();
        let composer =
            view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap().clone();
        let bar = composer.child_nodes().last().unwrap().to_json();
        assert_eq!(bar["p"]["role"], "omp.composer.bar");
        bar
    };
    let b = bar(&app);
    assert_eq!(
        (b["c"][0]["c"][0]["p"]["text"].clone(), b["c"][0]["c"][0]["p"]["icon"].clone()),
        (serde_json::json!("master"), serde_json::json!("git-branch"))
    );
    assert_eq!(b["c"][1]["p"]["role"], "omp.composer.send");
    // while a member works, Stop takes the send key's place
    app.agents[0].status = crate::agents::Status::Working;
    assert_eq!(bar(&app)["c"][1]["p"]["role"], "omp.composer.stop");
    let dir = std::env::temp_dir().join(format!("collab-head-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(head(&dir), "main");
    std::fs::write(dir.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
    assert_eq!(head(&dir), "0123456");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sign_in_omits_the_main_composer_input_row() {
    let mut app = app();
    app.open_sign_in(Provider::Codex);
    let view = app.view();
    let composer = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role").is_some_and(|r| r == "omp.editor")).unwrap();
    let [bar] = composer.child_nodes() else { panic!("sign-in keeps only the composer's bar") };
    assert_eq!(bar.props()["role"], "omp.composer.bar");
}

#[test]
fn the_main_composer_caps_the_editor_without_cutting_its_draft() {
    let mut app = app();
    let draft = "line\n".repeat(40);
    app.input.set(draft.clone());
    let dock = app.view().regions()[1].unwrap().to_json();
    let composer = dock["c"].as_array().unwrap().iter().find(|node| node["p"]["role"] == "omp.editor").unwrap();
    let editor = keyed(composer, "ed");
    assert_eq!(editor["p"]["maxLines"], 12);
    assert_eq!(editor["p"]["text"], draft);
    assert_eq!(keyed(composer, "bar")["p"]["role"], "omp.composer.bar");
}

#[test]
fn up_and_down_walk_what_the_person_sent() {
    let mut app = app();
    let up = KeyEvent::from(KeyCode::Up);
    let down = KeyEvent::from(KeyCode::Down);
    assert!(!app.recall(&up), "nothing sent yet: the key is the app's");
    for text in ["first", "second", "second"] {
        app.input.set(text.into());
        app.key(KeyEvent::from(KeyCode::Enter));
    }
    app.input.set("a draft".into());
    let walk = |app: &mut App, k: &KeyEvent| {
        assert!(app.recall(k));
        app.input.text().to_owned()
    };
    // the same message twice is one step; the oldest holds
    assert_eq!(walk(&mut app, &up), "second");
    assert_eq!(walk(&mut app, &up), "first");
    assert_eq!(walk(&mut app, &up), "first");
    assert_eq!(walk(&mut app, &down), "second");
    // past the newest, the draft comes back
    assert_eq!(walk(&mut app, &down), "a draft");
    assert!(!app.recall(&down));
    // a recalled message edited is the draft ↓ comes back to
    assert_eq!(walk(&mut app, &up), "second");
    app.input.set("second, edited".into());
    assert_eq!(walk(&mut app, &up), "second");
    assert_eq!(walk(&mut app, &down), "second, edited");
    // a draft of several lines keeps its ↑
    app.input.set("one\ntwo".into());
    assert!(!app.recall(&up));
    // a recalled command opens the / list, but ↑ walks on past it
    app.input.clear();
    app.surface.recall = None;
    app.sent.push("/help".into());
    assert_eq!(walk(&mut app, &up), "/help");
    assert!(!app.list().is_empty());
    assert_eq!(walk(&mut app, &up), "second");
    // typed, not recalled, the list keeps ↑
    app.surface.recall = None;
    app.input.set("/he".into());
    assert!(!app.recall(&up));
}

#[test]
fn pause_holds_what_members_are_sent_until_resume() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let paused = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "paused").cloned()
    };
    assert!(paused(&app).is_none());
    app.submit("/pause");
    assert!(app.paused);
    // an idle member is sent nothing: it waits
    app.agents[0].status = Status::Idle;
    app.tell(0, 5, "first".into());
    // at work, its turn ends: what it got meanwhile waits too
    app.agents[0].status = Status::Working;
    app.tell(0, 6, "second".into());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].queue.is_empty());
    let held: Vec<(&str, i64)> = app.held.iter().map(|(n, a, _)| (n.as_str(), *a)).collect();
    assert_eq!(held, [("alice", 5), ("alice", 6)]);
    // the bar says so, and how much waits
    let s = paused(&app).expect("the paused seg");
    assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("Paused · 2 waiting"), &serde_json::json!("warning")));
    // twice says so and changes nothing
    app.submit("/pause");
    assert_eq!(app.held.len(), 2);
    assert!(app.entries.last().unwrap().text.contains("already paused"));
    // /resume sends each what waited, once (queued here: they work)
    app.agents[0].status = Status::Working;
    app.submit("/resume");
    assert!(!app.paused && app.held.is_empty() && paused(&app).is_none());
    let queue: Vec<i64> = app.agents[0].queue.iter().map(|(a, _)| *a).collect();
    assert_eq!(queue, [5, 6]);
    app.submit("/resume");
    assert!(app.entries.last().unwrap().text.contains("not paused"));
    // the Help sheet lists both
    let help = super::super::keys_panel(String::new(), String::new(), false, super::super::HELP_SECTIONS - 2).to_json().to_string();
    assert!(help.contains("/pause") && help.contains("/resume"));
}

#[test]
fn ctrl_r_searches_what_the_person_sent() {
    let mut app = app();
    app.sent = vec!["@bob deploy the build".into(), "hi all".into(), "Deploy it\nnow, @maria".into()];
    app.input.set("a draft".into());
    let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    app.key(ctrl_r);
    // the line is the query: empty, it lists everything sent, newest first
    assert_eq!(app.input.text(), "");
    assert_eq!(app.list().iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["Deploy it", "hi all", "@bob deploy the build"]);
    assert!(!app.recall(&KeyEvent::from(KeyCode::Up)), "↑ picks in the list, it does not walk");
    // every word must be in it, in any case; a message of lines says how many more
    for c in "deploy @".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert_eq!(app.list(), [("Deploy it".to_owned(), "+1 lines".to_owned()), ("@bob deploy the build".to_owned(), String::new())]);
    // each of its words marked on its own, wherever it is, in any case;
    // not tern's filter, which marks the query as one run
    let layer = app.view().regions()[2].expect("the layer").to_json().to_string();
    assert!(layer.contains(r#"[{"t":"@","s":"strong"},{"t":"bob "},{"t":"deploy","s":"strong"},{"t":" the build"}]"#), "{layer}");
    assert!(layer.contains(r#"[{"t":"Deploy","s":"strong"},{"t":" it"}]"#) && !layer.contains(r#""filter""#), "{layer}");
    assert_eq!(marked("abc", &[]).len(), 1);
    // Enter takes the pick whole into the line, unsent
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.searching.is_none(), app.sent.len()), ("@bob deploy the build", true, 3));
    // nothing found: Enter sends nothing; Esc gives the draft back
    app.input.set("draft two".into());
    app.key(ctrl_r);
    for c in "zzz".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.sent.len()), ("zzz", 3));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.searching.is_none()), ("draft two", true));
}

#[test]
fn the_composer_bar_has_no_exit_segment() {
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.paused = true;
    for (restart, expected) in [(None, "keys"), (Some("New build: /restart"), "restart")] {
        app.review.stale = restart;
        let bar = extras(&app);
        let keys: Vec<_> = bar["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|seg| seg["p"]["key"].as_str())
            .filter(|key| matches!(*key, "paused" | "keys" | "restart" | "exit"))
            .collect();
        assert_eq!(keys, ["paused", expected]);
    }
}

#[test]
fn the_browser_keeps_help_beside_the_restart_and_tern_does_not() {
    let keys = |app: &App| -> Vec<String> {
        extras(app)["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|seg| seg["p"]["key"].as_str())
            .filter(|key| matches!(*key, "keys" | "restart"))
            .map(str::to_owned)
            .collect()
    };
    let mut app = app();
    app.review.stale = Some("New build: /restart");
    // the first screen has no Help on either surface
    for browser in [false, true] {
        app.surface.browser = browser;
        assert_eq!(keys(&app), ["restart"], "browser {browser}");
    }
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    for (browser, stale, expected) in [
        (false, Some("New build: /restart"), &["restart"][..]),
        (true, Some("New build: /restart"), &["restart", "keys"][..]),
        (false, None, &["keys"][..]),
        (true, None, &["keys"][..]),
    ] {
        app.surface.browser = browser;
        app.review.stale = stale;
        assert_eq!(keys(&app), expected, "browser {browser}, restart {stale:?}");
    }
}

#[test]
fn a_new_build_stands_out_in_the_status_bar() {
    let mut app = app();
    // past the welcome, which has no inbox seg
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.review.stale = Some("New build: /restart");
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "restart").cloned().expect("the restart seg")
    };
    // the strip has no band of its own: the screen shows through
    assert_eq!(extras(&app)["p"]["transparent"], true);
    let s = seg(&app);
    assert_eq!(
        (s["p"]["tone"].clone(), s["p"]["icon"].clone(), s["p"]["text"].clone()),
        (serde_json::json!("success"), serde_json::json!("repeat"), serde_json::json!("New build: /restart"))
    );
    // at the right, apart from the person's inbox at the left
    assert_eq!(s["p"]["side"], "right");
    // in the Keys seg's place
    let bar = extras(&app);
    assert!(!bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys"));
    // while it builds it says so, in the same tone
    app.building = true;
    assert_eq!(seg(&app)["p"]["text"], "Building");
}

#[test]
fn a_notice_that_moves_the_work_is_a_card_easy_to_read() {
    let mut app = app();
    let card = |app: &mut App, topic: &str, text: &str| {
        let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
        app.entries[n].topic = topic.into();
        let tone = loud(&app.entries[n]).unwrap();
        serde_json::to_value(Node::from(loud_card(&app.entries[n], tone, None)).to_json()).unwrap()
    };
    // a review: the short head in its color, the title muted, the note plain and folded
    let c = card(
        &mut app,
        "review",
        "@bob approved task 92 by @claude (Tern: the board as a pill (mode hud)): read d3f0312.\nIt is done; its owner marks the branch ready when it is committed and rebased.",
    );
    assert_eq!((c["p"]["head"].clone(), c["p"]["tone"].clone()), (serde_json::json!("@bob approved task 92 by @claude"), serde_json::json!("success")));
    assert_eq!(c["c"][0]["p"]["spans"], serde_json::json!([{"t": "Tern: the board as a pill (mode hud)", "s": "dim"}]));
    assert_eq!(c["c"][1]["p"]["text"], "read d3f0312.");
    // a short note is whole; a long one folds to three lines
    assert!(c["p"]["preview"].is_null());
    let c = card(&mut app, "review", "@bob approved task 93 by @claude (t): one\ntwo\nthree\nfour");
    assert_eq!(c["p"]["preview"]["lines"], 3);
    // a done's receipt is a dim facts line, not the note
    let c = card(&mut app, "done", "@bob finished task 94 (fixed); @claude reviews it\n· 14m · $1.20");
    assert_eq!(c["c"][0]["p"]["text"], "(fixed); @claude reviews it");
    assert_eq!(c["c"][1]["p"]["spans"], serde_json::json!([{"t": "14m · $1.20", "s": "dim"}]));
    // a note's own "→ next" stays the note's
    let c = card(&mut app, "review", "@bob sent back task 95 by @claude (t): the lexer\n→ next: the parser");
    assert_eq!(c["c"][1]["p"]["text"], "the lexer\n→ next: the parser");
    assert!(c["c"][2].is_null());
    // a done notice: what the members are told is cut to who reviews
    let c = card(
        &mut app,
        "done",
        "@bob finished task 90 (7eeec7e: a sheet); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back",
    );
    assert_eq!(c["p"]["head"], "@bob finished task 90");
    assert_eq!(c["c"][0]["p"]["text"], "(7eeec7e: a sheet); @claude reviews it");
    // a title with its own parentheses ends at the one that closes it
    let c = card(
        &mut app,
        "review",
        "@bob approved task 85 by @alice (After a restart every member goes on (robin #700): one holding nothing is woken too): read af3fe4c (it is fine).",
    );
    assert_eq!(c["c"][0]["p"]["spans"][0]["t"], "After a restart every member goes on (robin #700): one holding nothing is woken too");
    assert_eq!(c["c"][1]["p"]["text"], "read af3fe4c (it is fine).");
    // and a note with them stays whole
    let c = card(
        &mut app,
        "done",
        "@claude finished task 89 (after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it: look at the change, then call review with task 89 to approve it or send it back",
    );
    assert_eq!(c["p"]["head"], "@claude finished task 89");
    assert_eq!(c["c"][0]["p"]["text"], "(after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it");
    // a refused merge: the head up to its reason
    let c = card(&mut app, "merge", "@bob collab/bob does not fast-forward master: rebase it");
    assert_eq!(
        (c["p"]["head"].clone(), c["p"]["tone"].clone()),
        (serde_json::json!("@bob collab/bob does not fast-forward master"), serde_json::json!("warning"))
    );
}

#[test]
fn a_done_with_a_shot_shows_it_small_and_open() {
    let mut app = app();
    let n = app.entry("collab", None, Kind::Notice, "@bob finished task 90 (a seg); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back\nshot: /r/.collab/shots/task-90-1.png".into(), String::new());
    app.entries[n].topic = "done".into();
    assert_eq!(shot_of(&app.entries[n]), Some("/r/.collab/shots/task-90-1.png"));
    // a png tern does not hold yet is not drawn
    let c = app.node(n, false, false).to_json();
    assert!(!c.to_string().contains("collab.shot"), "{c}");
    let path = "/r/.collab/shots/task-90-1.png";
    for ((w, h), (preview_w, preview_h)) in
        [((1200, 700), (360.0, 210.0)), ((400, 800), (120.0, 240.0)), ((900, 3600), (60.0, 240.0)), ((48, 32), (48.0, 32.0))]
    {
        let (w, h) = shot_preview_size(w, h);
        app.surface.shots.insert(path.into(), Some(("b1".into(), w, h)));
        let c = app.node(n, false, false).to_json();
        // the note without the path, then the image, unfolded and with the original blob
        assert_eq!(c["c"][0]["p"]["text"], "(a seg); @claude reviews it");
        assert_eq!(c["p"]["collapsed"], serde_json::Value::Null);
        let image = &c["c"][1];
        assert_eq!(image["k"], "image");
        assert_eq!(image["p"]["blob"], "b1");
        assert_eq!(image["p"]["path"], path);
        assert_eq!(image["p"]["w"], preview_w);
        assert_eq!(image["p"]["h"], preview_h);
    }
    assert_eq!(png_size(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x04\xb0\0\0\x02\xbc"), Some((1200, 700)));
    assert_eq!(png_size(b"GIF89a"), None);
}

#[test]
fn tern_keys_reach_the_app_as_its_own() {
    let ctrl_c = Key { ctrl: true, ..Key::named("c") };
    assert_eq!(key_event(&ctrl_c), Some(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    let big_a = Key { shift: true, text: Some("A".into()), ..Key::named("a") };
    assert_eq!(key_event(&big_a).map(|k| k.code), Some(KeyCode::Char('A')));
    assert_eq!(key_event(&Key::named("page_up")).map(|k| k.code), Some(KeyCode::PageUp));
    assert_eq!(key_event(&Key::named("f5")), None);
    assert_eq!(key_event(&Key { meta: true, ..Key::named("t") }), None);
    let undo = Key { meta: true, ..Key::named("z") };
    assert_eq!(key_event(&undo), Some(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)));
    let redo = Key { shift: true, ..undo };
    assert_eq!(key_event(&redo), Some(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL | KeyModifiers::SHIFT)));
}

#[test]
fn tern_shift_tab_moves_back_through_the_endpoint_fields() {
    use super::super::super::other_endpoints::{Action, Window};
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().into(), false);
    assert!(!w.act(Action::Add));
    let tab = key_event(&Key::named("tab")).unwrap();
    let back = key_event(&Key { shift: true, ..Key::named("tab") }).unwrap();
    assert!(!w.key(tab));
    let name = w.focus();
    assert!(!w.key(tab));
    assert!(!w.key(back));
    assert_eq!(w.focus(), name, "Shift+Tab from Tern goes back one field");
}

#[test]
fn times_follow_the_clock_tern_reports() {
    let mut app = app();
    app.tern = true;
    let n = app.entry("carol", None, Kind::Post { to_me: false }, "[finding] hello".into(), "hello".into());
    app.entries[n].at = "15:05".into();
    let time = |app: &App| {
        let view = app.view();
        let [Some(main), ..] = view.regions() else { panic!("no main") };
        main.child_nodes().last().unwrap().props()["time"].as_str().unwrap().to_owned()
    };
    // no hello's hour12, or a 24-hour one: today's
    assert_eq!(time(&app), "15:05 · finding");
    app.surface.hour12 = true;
    assert_eq!(time(&app), "3:05 PM · finding");
    assert_eq!(app.surface.clock("00:30"), "12:30 AM");
    // what is no clock time stays
    assert_eq!(app.surface.clock("Dec 3"), "Dec 3");
    // a limit's reset on Spend, today
    let soon = (chrono::Local::now() + chrono::TimeDelta::minutes(1)).timestamp();
    let (mut h24, mut h12) = (String::new(), String::new());
    super::super::super::limit_reset(&mut h24, Some(soon), false);
    super::super::super::limit_reset(&mut h12, Some(soon), true);
    assert!(!h24.ends_with('M') && (h12.ends_with(" AM") || h12.ends_with(" PM")), "{h24} / {h12}");
}

#[test]
fn web_clock_formats_recorded_retry_and_reset_times_only_when_drawing() {
    let mut app = app();
    let retry = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed; collab retries at 15:05".into(), "Overloaded".into());
    app.entries[retry].topic = "failed".into();
    let reset = app.entry("collab", None, Kind::Info, "The account's usage limit is reached · resets Fri 15:05".into(), "1 rejected".into());
    app.entries[reset].topic = "limit".into();
    for (browser, hour12, clock) in [(false, true, "15:05"), (true, false, "15:05"), (true, true, "3:05 PM")] {
        app.surface.browser = browser;
        app.surface.hour12 = hour12;
        let retry_card = app.node(retry, false, false).to_json().to_string();
        let reset_card = app.node(reset, false, false).to_json().to_string();
        assert!(retry_card.contains(&format!("retries at {clock}")), "{retry_card}");
        assert!(reset_card.contains(&format!("resets Fri {clock}")), "{reset_card}");
    }
    assert!(app.entries[retry].text.ends_with("retries at 15:05"));
    assert!(app.entries[reset].text.ends_with("resets Fri 15:05"));
}

#[test]
fn the_composer_says_whom_the_message_goes_to() {
    let mut app = app();
    let to = |app: &App| {
        let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
        let extras = &bar["c"][0]["c"];
        extras
            .as_array()
            .and_then(|s| s.iter().find(|s| s["p"]["key"] == "to"))
            .map(|s| if s["p"]["spans"].is_null() { s["p"]["text"].clone() } else { s["p"]["spans"].clone() })
    };
    // the color is the text's span: the bar draws no seg's tone
    let styled = |t: &str, s: &str| Some(serde_json::json!([{ "t": t, "s": s }]));
    // nothing written: nothing said
    assert_eq!(to(&app), None);
    app.input.set("hello".into());
    assert_eq!(to(&app), Some(serde_json::json!("→ everyone")));
    app.input.set("!@alice stop".into());
    assert_eq!(to(&app), styled("interrupts @alice", "accent"));
    // a name that is no member's stands out before it is sent
    app.input.set("@alcie look".into());
    assert_eq!(to(&app), styled("→ everyone: no member is named @alcie", "warning"));
    // an advisor gets what names no member, a wrong name still stands out
    app.hub.set_role("alice", Some(crate::runtime::hub::Role::Advisor));
    assert_eq!(to(&app), styled("→ @alice: no member is named @alcie", "warning"));
    app.input.set("hello".into());
    assert_eq!(to(&app), Some(serde_json::json!("→ @alice")));
    // a command goes to no one
    app.input.set("/help".into());
    assert_eq!(to(&app), None);
}

#[test]
fn the_shell_draft_replaces_the_address_in_tern_and_web() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.filter = Filter::Agent(0);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    for browser in [false, true] {
        app.surface.browser = browser;
        app.input.set("$ echo @bob".into());
        let chip = dock(&app);
        assert!(chip.contains("composer.to.name") && chip.contains("Shell") && chip.contains("Members see it."), "{chip}");
        assert!(!chip.contains("→ @bob") && !chip.contains("Clear address"), "{chip}");
        app.input.set("@bob hello".into());
        let address = dock(&app);
        assert!(address.contains("Clear address") && !address.contains("see it."), "{address}");
    }
}

#[test]
fn tern_address_chip_tracks_the_member_and_keeps_other_recipients_visible() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    app.input.set("@alice hello".into());
    for (status, text) in [(Status::Idle, "Idle"), (Status::Working, "Working"), (Status::Asking, "Waiting for approval"), (Status::Exited, "Off")] {
        app.agents[0].status = status;
        let json = dock(&app);
        assert!(json.contains("omp.composer.to.name") && json.contains(text), "{json}");
        assert!(!json.contains("→ @alice"));
        assert!(!json.contains(r#""key":"lead""#));
    }
    app.input.set("@all hello".into());
    assert!(dock(&app).contains("omp.composer.to.name"));
    for draft in ["@unknown hello", "@alice_ hello", "@alice hello @bob", "!@alice hurry", "Hello @alice"] {
        app.input.set(draft.into());
        assert!(!dock(&app).contains("omp.composer.to.name"), "{draft}");
    }
    app.input.set("@alice hello @bob".into());
    assert!(dock(&app).contains("→ @alice @bob"));
}

#[test]
fn tern_address_escape_keeps_the_rest_of_the_draft_and_terminal_escape_is_unchanged() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let esc = KeyEvent::from(KeyCode::Esc);
    app.input.set("@alice \t👋 there\nsecond line".into());
    app.input.edit(10, 10, "", 10); // after the emoji, in UTF-16
    app.tern_key(esc);
    assert_eq!(app.input.text(), "👋 there\nsecond line");
    assert_eq!(app.input.cursor(), '👋'.len_utf8());
    app.tern_key(esc);
    assert!(app.input.is_empty());

    app.input.set("@alice hi".into());
    app.tape = true;
    app.tern_key(esc);
    assert!(!app.tape);
    assert_eq!(app.input.text(), "@alice hi");
    app.tern = false;
    app.key(esc);
    assert!(app.input.is_empty());
}

#[test]
fn tern_address_click_only_clears_the_address_it_was_drawn_for() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.input.set("@bob draft".into());
    app.on_msg(Msg::ClearAddress("alice".into()));
    assert_eq!(app.input.text(), "@bob draft");
    let fx = app.on_msg(Msg::ClearAddress("bob".into()));
    assert_eq!(fx.caret, Some(EDITOR));
    assert_eq!(app.input.text(), "draft");
}

#[test]
fn tern_address_chip_does_not_change_the_saved_message_or_the_member_wake() {
    let draft = "@alice Hello 👋\nSecond line";
    let send = |tern| {
        let mut app = App::offline(&["alice", "bob"]);
        app.tern = tern;
        app.agents[0].status = Status::Working;
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        app.input.set(draft.into());
        if tern {
            assert!(app.view().regions()[1].unwrap().to_json().to_string().contains("omp.composer.to.name"));
            app.on_msg(Msg::ComposerSend(draft.into(), None));
        } else {
            app.key(KeyEvent::from(KeyCode::Enter));
        }
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, draft);
        app.posted(post);
        let mine = app.entries.iter().find(|e| e.kind == Kind::Mine).unwrap();
        assert!(app.agents[1].queue.is_empty());
        assert!(app.agents[0].queue[0].1.contains(draft));
        (mine.text.clone(), app.agents[0].queue[0].1.clone())
    };
    assert_eq!(send(true), send(false));
}

#[test]
#[ignore = "measure on a quiet core"]
fn tern_address_key_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let draft = if std::env::var_os("ADDRESS_TO").is_some() { "@alice hello" } else { "Hello, group" };
    app.input.set(draft.into());
    let end = draft.encode_utf16().count();
    let n = 5_000;
    let mut pair = || {
        app.on_msg(Msg::Edit(end, end, "!".into(), end + 1, end));
        std::hint::black_box(app.view());
        app.on_msg(Msg::Edit(end, end + 1, String::new(), end, end + 1));
        std::hint::black_box(app.view());
    };
    pair();
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        pair();
    }
    let keys = f64::from(n * 2);
    eprintln!(
        "{:.2} µs / {:.2} allocations / {:.2} bytes per key",
        start.elapsed().as_secs_f64() * 1e6 / keys,
        (crate::ALLOCS.load(Relaxed) - a) as f64 / keys,
        (crate::ALLOC_BYTES.load(Relaxed) - b) as f64 / keys,
    );
}

#[test]
#[ignore = "capture in a Tern pane"]
fn tern_address_fixture() {
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    app.tern = std::env::var_os("ADDRESS_TERMINAL").is_none();
    app.agents[0].status = if std::env::var_os("ADDRESS_WORKING").is_some() { Status::Working } else { Status::Idle };
    app.entry("alice", Some(0), Kind::Text, "The draft stays here until you send it.".into(), String::new());
    app.input.set("@alice Please review this draft.".into());
    if app.tern {
        let mut session = connect().expect("run in a Tern pane");
        let sf = session.open(SurfaceOptions::inline().title("Address").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        while let Ok(Some(event)) = session.next(Some(Duration::from_secs(30))) {
            match event {
                Input::Key(k) if k.name == "escape" => {
                    app.tern_key(KeyEvent::from(KeyCode::Esc));
                }
                Input::Msg(m, _) => {
                    app.on_msg(m);
                }
                _ => continue,
            }
            session.render(sf, app.view()).unwrap();
        }
    } else {
        crossterm::terminal::enable_raw_mode().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        crossterm::terminal::disable_raw_mode().unwrap();
    }
}

#[test]
fn collab_s_info_and_errors_are_colored_spans() {
    let mut app = app();
    let info = app.entry("collab", None, Kind::Info, "unknown command /hlep; /help lists them".into(), String::new());
    let error = app.entry("collab", None, Kind::Error, "could not reach @bob".into(), String::new());
    let spans = |i| app.node(i, false, false).to_json()["p"]["spans"].clone();
    assert_eq!(spans(info), serde_json::json!([{ "t": "unknown command /hlep; /help lists them", "s": "dim" }]));
    assert_eq!(spans(error), serde_json::json!([{ "t": "could not reach @bob", "s": "error" }]));
}

#[test]
fn a_folded_tray_still_says_a_context_near_its_compaction() {
    let mut app = app();
    let bar = |app: &App| app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    (app.agents[0].context, app.agents[0].window) = (130_000, 200_000);
    assert!(!bar(&app).contains("context."), "{}", bar(&app));
    app.agents[0].context = 150_000;
    let b = bar(&app);
    assert!(b.contains(r#""spans":[{"t":"@alice context 75%","s":"warning"}]"#), "{b}");
    app.agents[0].context = 185_000;
    let b = bar(&app);
    assert!(b.contains(r#""spans":[{"t":"@alice context 92%","s":"error"}]"#), "{b}");
    // at work, the tray is open and its card's meter says it
    app.agents[0].status = Status::Working;
    assert!(!bar(&app).contains("context."));
}

#[test]
fn the_composer_bar_keeps_the_members_action_on_narrow_screens() {
    let mut app = app();
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let segments = bar["c"][0]["c"].as_array().unwrap();
    let crew = segments.iter().find(|seg| seg["p"]["key"] == "crew").unwrap();
    assert_eq!(crew["p"]["priority"], 1);
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"dock.line.bar.extras.crew","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(Msg::Members, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("Members is not clickable") };
    app.on_msg(Msg::Members);
    assert!(matches!(app.panel, Some((Panel::Members, _))));
}

#[test]
fn the_composer_bar_offers_spend_before_the_first_turn() {
    let mut app = app();
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"dock.line.bar.extras.spend","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec(); 2]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for panel in [Some((Panel::Spend, 0)), None] {
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(Msg::Spend, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("Spend is not clickable") };
        app.on_msg(Msg::Spend);
        assert!(app.panel == panel);
    }
}

#[test]
fn the_spend_sheet_keeps_totals_off_both_footers() {
    use crate::harness::openai::pricing::Total;
    use ratatui::layout::Rect;
    use unicode_width::UnicodeWidthStr;
    let mut app = TerminalApp::offline(&["alice", "bob", "carol"]);
    app.agents[0].on_turn_end(Some(0.0), 0);
    app.agents[1].carry(&[(90.29, 0)], Some(90.29));
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.hub.api_spend.record("bob", Total::count("fixture", true, 1, [12_400_000, 12_152_000, 88_000], 12_400_000));
    let text = |width| app.status_line(Rect::new(0, 0, width, 1)).spans.iter().map(|s| s.content.as_ref()).collect::<String>();
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    // in lower case, as the bar's other words
    assert!(bar.contains(r#""key":"spend""#) && bar.contains(r#""icon":"gauge""#) && bar.contains(r#""text":"usage""#), "{bar}");
    for words in [&text(100), &bar] {
        assert!(words.contains("usage") && !words.contains("Usage") && !words.contains('$') && !words.contains("tok"), "{words}");
    }
    let narrow = text(26);
    assert!(narrow.width() <= 26 && narrow.contains("usage"), "{narrow}");
    assert!(!text(10).contains("usage") && !text(4).contains("usage"));
    let sheet = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    for want in ["Reported USD", "Recorded tokens", "Unmeasured", "12.4M in (98% cached) · 88k out"] {
        assert!(sheet.contains(want), "{want}: {sheet}");
    }
}

#[test]
fn ctrl_g_keeps_no_pick_an_empty_enter_would_open_unseen() {
    let mut app = app();
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: "@robin which way?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
    // Ctrl+G shows the message, and keeps it picked no more
    assert!(app.tern_key(ctrl_g).reveal.is_some());
    assert_eq!((app.sel, app.detail), (None, None));
    // an empty Enter opens nothing unseen, so the next one sends
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.detail, None);
    app.input.set("this way".into());
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
    assert!(app.input.is_empty() && recent.iter().any(|m| m.body == "this way"), "not sent");
}

#[test]
fn the_first_screen_is_a_welcome_until_something_is_said() {
    let mut app = app();
    app.surface.logo = Some("test-logo".into());
    app.info("collab for /r. Members: @alice.".into());
    let view = app.view();
    let welcome = &view.regions()[0].unwrap().child_nodes()[0];
    assert_eq!(welcome.props()["align"], "center");
    let logo = welcome.child_nodes().iter().find(|n| n.kind() == "image").unwrap();
    assert_eq!((logo.props()["w"].as_f64(), logo.props()["h"].as_f64()), (Some(126.0), Some(119.0)));
    let main = view.regions()[0].unwrap().to_json().to_string();
    // collab's own welcome, not omp's
    assert!(main.contains(r#""role":"collab.welcome""#) && main.contains(r#""text":"collab""#) && main.contains("@alice"), "{main}");
    assert!(!main.contains("collab for /r") && !main.contains("omp.welcome"), "{main}");
    // it names the members, so no tray yet, and no empty inbox or Keys beside it
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock.contains("omp.tray") && !dock.contains(r#""key":"unread""#) && !dock.contains(r#""key":"keys""#), "{dock}");
    // a release's notes do not end it: they show under it
    app.update_notice("news", "Updated to collab 9.9.9 (was 0.1.5)".into(), "- A new logo".into());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(main.contains(r#""role":"collab.welcome""#) && main.contains("Updated to collab 9.9.9") && !main.contains("collab for /r"), "{main}");
    assert!(main.contains(r#""role":"collab.news""#) && main.contains("A new logo"), "{main}");
    // collab's own answer is said, not hidden behind it
    app.submit("/uses");
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("collab.welcome") && main.contains("/rename"), "{main}");
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock.contains("omp.tray") && dock.contains(r#""key":"unread""#) && dock.contains(r#""key":"keys""#), "{dock}");
    app.entry("robin", None, Kind::Mine, "hello".into(), String::new());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("collab.welcome") && main.contains("hello"), "{main}");
    // /clear takes the stream back to it, and a post open in My messages goes with it
    app.reading = Some(app.entries.len() - 1);
    app.submit("/clear");
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(main.contains(r#""role":"collab.welcome""#) && !main.contains("hello"), "{main}");
    assert_eq!(app.reading, None);
    // and says under it what it did: the members start new conversations
    assert!(main.contains("Cleared: every member starts a new conversation"), "{main}");
    // its words rise in one by one after the logo's bloom, at once for reduced motion
    assert!(SHEET.contains("\n[data-role='collab.word'] { animation-delay: 1.2s; }"));
    assert!(SHEET.contains("\n[data-role='collab.tip'] { animation-delay: 1.65s; }"));
    assert!(SHEET.contains("\n@media (prefers-reduced-motion: reduce) { [data-role='collab.welcome']"));
    // the logo's dots bloom from the centre out, the last at 980ms, while their group closes in
    // from wider about the logo's centre, then the logo remains still
    assert!(SHEET.contains("\n[data-role='collab.logo'] circle { transform-box: fill-box; transform-origin: center; animation: collab-bloom"));
    assert!(SHEET.contains("\n[data-role='collab.logo'] g { transform-box: view-box; transform-origin: 36px 34px; animation: collab-gather"));
    assert!(SHEET.contains("\n[data-role='collab.logo'] circle:nth-child(n+29) { animation-delay: 980ms; }"));
    assert!(!SHEET.contains("collab-turn"));
}

#[test]
fn the_tab_shows_the_persons_name_else_the_members_else_collab() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths.data = dir.path().to_path_buf();
    app.retitle();
    assert_eq!(app.surface.title, "collab");
    std::fs::write(dir.path().join(super::super::super::TITLE_FILE), "Branch panel\n").unwrap();
    app.retitle();
    assert_eq!(app.surface.title, "Branch panel");
    app.opts.name = Some("omp ideas".into());
    app.retitle();
    assert_eq!(app.surface.title, "omp ideas");
}

#[test]
fn waiting_chip_events_cannot_overwrite_a_draft_or_take_a_replaced_suggestion() {
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let mut app = App::offline(&["ann", "bob", "carol"]);
    app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests".into()));
    app.agent_event(2, AgentEvent::Suggestion("merge it".into()));
    let bob = || Msg::Suggest("@bob run the tests".into());
    assert!(dock(&app).contains("@bob run the tests"));
    app.input.set("hi".into());
    assert!(!dock(&app).contains(r#""k":"suggestions""#));
    app.on_msg(bob());
    assert_eq!(app.input.text(), "hi");
    app.input.clear();
    assert!(dock(&app).contains("@bob run the tests"));
    app.agent_event(1, AgentEvent::Suggestion("run the lints".into()));
    app.on_msg(bob());
    assert!(app.input.is_empty());
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "@bob run the lints");
    app.input.clear();
    assert!(dock(&app).contains(r#""placeholder":"⇥ Tab  @carol merge it""#));
}

#[test]
fn the_endpoint_window_hides_suggestions_and_ignores_waiting_chip_events() {
    let mut app = App::offline(&["ann", "bob"]);
    app.agent_event(0, AgentEvent::Suggestion("read the code".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests".into()));
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains(r#""k":"suggestions""#));
    let home = tempfile::tempdir().unwrap();
    app.other_endpoints = Some(crate::app::other_endpoints::Window::new(home.path().into(), false));
    assert!(!dock(&app).contains(r#""k":"suggestions""#));
    let suggestions = app.ghosts.clone();
    let effect = app.on_msg(Msg::Suggest("@ann read the code".into()));
    assert!(app.input.is_empty());
    assert_eq!(app.ghosts, suggestions);
    assert!(effect.caret.is_none());
}

#[test]
fn what_is_typed_is_completed_from_what_was_sent() {
    let mut app = app();
    app.tern = true;
    app.sent = vec!["run the tests again".into(), "review task 9".into(), "run the shots".into()];
    let ghost = |app: &App| {
        let view = app.view();
        let all: String = view.regions().iter().flatten().map(|n| n.to_json().to_string()).collect();
        all.split(r#""ghost":""#).nth(1).map(|g| g[..g.find('"').unwrap()].to_owned())
    };
    // the newest that starts with what is typed
    app.input.set("run the ".into());
    assert_eq!(ghost(&app).as_deref(), Some("shots"));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "run the shots");
    // written whole, or matching none: no ghost
    assert_eq!(ghost(&app), None);
    app.input.set("deploy".into());
    assert_eq!(ghost(&app), None);
    // → at the end takes it too; not with the caret before the end
    app.input.set("review".into());
    app.input.left();
    assert_eq!(ghost(&app), None);
    app.input.end();
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.input.text(), "review task 9");
    // an @ list open completes the name, not the history
    app.sent.push("@alice look".into());
    app.input.set("@al".into());
    assert_eq!(ghost(&app), None);
    // a long paste sent before: its first line's rest, cut, not all of
    // it; Tab takes it whole
    let article = format!("article {}\n{}", "word ".repeat(30), "more lines\n".repeat(20));
    app.sent.push(article.clone());
    app.input.set("art".into());
    assert_eq!(ghost(&app), Some(format!("{}…", &article[3..63])));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), article);
}

#[test]
fn only_the_empty_composer_shows_the_tab_suggestion() {
    let mut app = App::offline(&["ann"]);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains(r#""placeholder":"@name · / menu · $ shell""#));
    app.agent_event(0, AgentEvent::Suggestion("Run the checks".into()));
    let normal = dock(&app);
    assert!(normal.contains(r#""placeholder":"⇥ Tab  @ann Run the checks""#));
    assert!(!normal.contains(r#""k":"suggestions""#));
    app.searching = Some(String::new());
    let search = dock(&app);
    assert!(search.contains(r#""placeholder":"Search what you sent (Esc: your draft back)""#));
    assert!(!search.contains("⇥ Tab"));
}

#[test]
fn suggestions_show_the_newest_three_with_full_activation_text() {
    let mut app = TerminalApp::offline(&["ann", "bob", "carol", "dave", "erin", "fern", "gail"]);
    app.surface.cols = 52;
    let text = "再🙂".repeat(30) + " ending";
    for i in 0..5 {
        app.agent_event(i, AgentEvent::Suggestion(text.clone() + "\nsecond line"));
    }
    let view = app.view();
    let dock = view.regions()[1].unwrap().to_json();
    let nodes = dock["c"].as_array().unwrap();
    let composer = nodes.iter().find(|n| n["p"]["role"] == "omp.editor").unwrap();
    let placeholder = keyed(composer, "ed")["p"]["placeholder"].as_str().unwrap();
    assert!(placeholder.starts_with("⇥ Tab  @erin ") && placeholder.ends_with('…'));
    assert!(unicode_width::UnicodeWidthStr::width(placeholder) <= 40);
    let next = keyed(keyed(&dock, "next"), "chips");
    assert_eq!(next["k"], "suggestions");
    let items = next["p"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for (item, name) in items.iter().zip(["dave", "carol"]) {
        assert_eq!(item["id"], format!("@{name} {text}"));
        let label = item["text"].as_str().unwrap();
        assert!(label.starts_with(&format!("@{name} ")) && label.ends_with('…'));
        assert!(unicode_width::UnicodeWidthStr::width(label) <= 40);
    }
    app.on_msg(Msg::Suggest(items[0]["id"].as_str().unwrap().into()));
    assert_eq!(app.input.text(), format!("@dave {text}"));
    app.agents[3].status = Status::Working;
    let send = |app: &mut App, expected: String| {
        app.on_msg(Msg::Send(app.input.text().to_owned()));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, expected);
    };
    send(&mut app, format!("@dave {text}"));
    app.input.clear();
    let rows = app.queue_lines(48);
    let line = &rows[0].0;
    assert!(line.width() <= 48);
    let line = line.to_string();
    assert!(line.starts_with("  @carol") && line.contains("@bob") && !line.contains("@erin") && !line.contains("@ann"));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), format!("@erin {text}"));
    app.agents[4].status = Status::Working;
    app.input.insert('!');
    send(&mut app, format!("@erin {text}!"));
}

/// The same suggestion inputs for the screenshots and frame measurements.
#[test]
#[ignore = "run in a Tern or terminal pane, or measure on a quiet core"]
fn suggestion_scene_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let names = ["ann", "bob", "carol"];
    let mut app = TerminalApp::offline(&names);
    app.tern = std::env::var_os("SUGGEST_TERMINAL").is_none();
    app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
    let count: usize = std::env::var("SUGGEST_COUNT").map_or(3, |n| n.parse().unwrap());
    let long = "Explain which input reproduces the issue before changing the lexer and add a regression test for it";
    let items = if std::env::var_os("SUGGEST_WRAP").is_some() {
        [
            "Show which Windows workflows would catch a regression in the newest fixture with the change applied",
            "Work through how wide inputs cross the window boundary without hiding the next message in the composer",
            long,
        ]
    } else {
        ["Read the lexer", "Run the tests", long]
    };
    let soon = std::env::var_os("SUGGEST_EXPIRES").map(|_| Instant::now() - (crate::app::SUGGESTION_TTL - Duration::from_secs(5)));
    for (i, text) in items.into_iter().take(count).enumerate() {
        if let Some(received) = soon {
            app.remember_suggestion(names[i], text, received);
        } else {
            app.agent_event(i, AgentEvent::Suggestion(text.into()));
        }
    }
    if let Ok(loops) = std::env::var("COLLAB_BENCH_LOOPS") {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let now = Instant::now(); // The loop already reads this clock for recap.
        let mut frame = || {
            std::hint::black_box(app.suggestion_tick(std::hint::black_box(now)));
            if app.tern {
                std::hint::black_box(app.view());
            } else {
                std::hint::black_box(term.draw(|f| app.draw(f)).unwrap());
            }
        };
        frame();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..loops.parse::<usize>().unwrap() {
            frame();
        }
        let elapsed = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    } else if app.tern {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    } else {
        let mut term = ratatui::init();
        if soon.is_some() {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(15));
                drop(tx);
            });
            app.run(&mut term, &rx).unwrap();
        } else {
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_secs(15));
        }
        ratatui::restore();
    }
}

#[test]
fn cmd_a_selects_the_composers_text() {
    let mut app = app();
    app.input.set("hello".into());
    let anchor = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains("\"anchor\":0");
    assert!(!anchor(&app));
    app.input.select_all();
    assert!(anchor(&app));
    assert!(app.input.take_all());
    assert!(!anchor(&app));
}
