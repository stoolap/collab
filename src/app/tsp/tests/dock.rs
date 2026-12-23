use super::*;

#[test]
fn a_running_check_has_its_row_over_the_composer() {
    let app = App::offline(&["alice"]);
    let checks = |app: &App| {
        app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("collab.checks"))).map(|n| n.to_json())
    };
    assert!(checks(&app).is_none());
    app.hub.check_start(4, "1a2b3c4");
    let s = checks(&app).unwrap().to_string();
    assert!(s.contains("omp.hud.progress") && s.contains("check · task 4") && s.contains("\"elapsed\""), "{s}");
    assert!(!s.contains("\"value\"") && !s.contains("/1710"), "{s}");
    // its nextest run's place fills the bar, a failure in red
    let progress = |done, failed| Some(crate::nextest::Progress { done, total: 1710, failed });
    app.hub.check_progress(4, "1a2b3c4", progress(812, 1));
    let s = checks(&app).unwrap().to_string();
    assert!(s.contains(" · 812/1710") && s.contains(" · 1 failed") && s.contains("\"error\""), "{s}");
    assert!(s.contains(&format!("\"value\":{}", 812.0 / 1710.0)), "{s}");
    // at the summary it sweeps again
    app.hub.check_progress(4, "1a2b3c4", None);
    assert!(!checks(&app).unwrap().to_string().contains("\"value\""));
    // gone once it ends
    assert!(app.hub.check_end(4, "1a2b3c4"));
    assert!(checks(&app).is_none());
}

#[test]
fn the_persons_posts_a_member_has_not_got_wait_in_the_queue() {
    let mut app = App::offline(&["alice", "bob"]);
    let queue = |app: &App| {
        app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue"))).map(|n| n.to_json())
    };
    assert!(queue(&app).is_none());
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    app.agents[0].harness = crate::harness::Kind::Claude;
    // an OpenAI member moves its command too (`Live::steer`); Antigravity's does not
    app.agents[1].harness = crate::harness::Kind::Antigravity;
    let post = |id: i64, author: &str, body: &str| crate::runtime::hub::Posted {
        id,
        author: author.into(),
        kind: "say".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    };
    app.posted(post(7, "robin", "hello all\nsecond line"));
    // a member's post is no queue of the person's
    app.posted(crate::runtime::hub::Posted { mentions: vec!["alice".into()], ..post(8, "bob", "@alice look") });
    let q = queue(&app).expect("the queue");
    let items = q["c"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{q}");
    assert_eq!(
        (&items[0]["p"]["role"], &items[0]["c"][1]["p"]["text"], &items[0]["c"][2]["p"]["text"]),
        (&serde_json::json!("omp.queue.item"), &serde_json::json!("hello all"), &serde_json::json!("waits for @alice @bob"))
    );
    // Steer at the row's end cuts in, so it goes now, a
    // quiet icon, not a loud button
    let steer = &items[0]["c"][3]["p"];
    assert_eq!(
        (&steer["key"], &steer["icon"], &steer["variant"]),
        (&serde_json::json!("steer"), &serde_json::json!("send"), &serde_json::json!("quiet")),
        "{q}"
    );
    assert_eq!(steer["title"], "Steer: deliver this now. A running command stops for @bob.");
    // once alice has read it in the group, mid-turn, it waits for bob
    // alone, though her queue still holds it till her turn ends
    let slot = app.hub.join("alice").expect("a slot");
    app.hub.set_seen(slot, 7);
    assert_eq!(app.hub.seen("alice"), 7);
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][3]["p"]["title"], "Steer: interrupt the turn and deliver this now. A running command stops.");
    app.agents[0].queue.clear();
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
    app.agents[1].queue.clear();
    assert!(queue(&app).is_none());
    // "waits for" sits on the post's line, not above its middle
    assert!(SHEET.contains("[data-role='omp.queue.count'] { flex: none; position: relative; top: 3px; }"));
}

#[test]
fn a_queued_post_cancelled_reaches_no_one_and_leaves_the_group() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    let id = app.hub.post("robin", "say", "@alice wait, not that").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice wait, not that".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    app.held.push(("bob".into(), id, format!("[collab] #{id} @robin wrote to you:\n@alice wait, not that")));
    let q = app.view().regions()[1]
        .unwrap()
        .child_nodes()
        .iter()
        .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue")))
        .map(|n| n.to_json())
        .expect("the queue");
    // the newest one no member has: "⌥ ↑ Edit" after Steer at the row's end
    assert_eq!(q["c"][0]["c"][4]["p"]["key"], "edit", "{q}");
    assert_eq!(q["c"][0]["c"][4]["c"][0]["p"]["keys"], serde_json::json!(["alt", "up"]), "{q}");
    // Alt+↑ takes it back, only into an empty composer
    let alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
    app.input.set("draft".into());
    assert!(!app.edit_queued(&alt_up));
    app.input.clear();
    assert!(app.edit_queued(&alt_up));
    assert!(app.agents[0].queue.is_empty() && app.held.is_empty());
    assert!(app.queued().is_empty());
    // the stream says so; the group has it no more; its text is back to mend
    let e = app.entries.iter().find(|e| e.post == id).unwrap();
    assert!(e.kind == Kind::Info && e.text == "taken back: @alice wait, not that", "{}", e.text);
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
    assert!(recent.iter().all(|r| r.id != id));
    assert_eq!(app.input.text(), "@alice wait, not that");
    // Edit's click with a draft written meanwhile: back over it, nothing lost
    let again = app.hub.post("robin", "say", "@alice once more").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: again,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice once more".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    app.input.set("a draft".into());
    app.unsend(again);
    assert_eq!(app.input.text(), "@alice once more\na draft");
    app.input.clear();
    // one an idle member got at once, or one a member read, has no
    // Cancel and stays
    let cancel = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains(r#""key":"edit""#);
    let to_all = app.hub.post("robin", "say", "both of you").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: to_all,
        author: "robin".into(),
        kind: "say".into(),
        body: "both of you".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    assert_eq!(app.queued().len(), 1);
    assert!(!cancel(&app));
    app.unsend(to_all);
    assert_eq!(app.agents[0].queue.len(), 1);
    app.agents[0].queue.clear();
    let read = app.hub.post("robin", "say", "@alice and this").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: read,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice and this".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    assert!(cancel(&app));
    let slot = app.hub.join("alice").expect("a slot");
    app.hub.set_seen(slot, read);
    app.held.push(("bob".into(), read, format!("[collab] #{read} @robin wrote to you:\n@alice and this")));
    assert!(!cancel(&app));
}
