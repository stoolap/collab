use super::*;

#[test]
fn help_opens_the_keys_panel() {
    let mut app = app();
    app.tern = true;
    // past the welcome, which has no Keys seg
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    // a seg in the bar opens it too
    let bar = extras(&app);
    assert!(bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys" && s["p"]["text"] == "Help" && s["p"]["icon"] == "help"));
    // in the composer's bar, as omp's status line: no status row of its
    // own in the dock, which collab's sheet would place
    assert!(!app.view().regions()[1].unwrap().child_nodes().iter().any(|n| n.kind() == "status"));
    assert!(!SHEET.contains("collab.beside") && !SHEET.contains("dock.bar"));
    // a word with no space ("open_branch/pick_branch_row/…") breaks in
    // its box, the task list's popup too, rather than run past it;
    // with no weight, any rule of the kit's wins
    assert!(SHEET.contains("\n:where(*) { overflow-wrap: break-word; }"));
    app.submit("/help");
    assert!(app.panel == Some((Panel::Keys, 0)));
    let view = app.view();
    let o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
    assert_eq!((&o["p"]["role"], &o["p"]["actions"]["outside"]), (&serde_json::json!("omp.overlay.hotkeys"), &serde_json::json!("close")));
    let layout = keyed(&o, "layout");
    let sections = keyed(layout, "sections")["c"].as_array().unwrap().iter().filter(|node| node["p"]["role"] == "collab.help.section").collect::<Vec<_>>();
    assert_eq!(
        sections.iter().map(|node| node["p"]["text"].as_str().unwrap()).collect::<Vec<_>>(),
        ["Writing  11", "Panels  6", "A member asks  3", "Group  10", "Members  16", "Tasks  14", "Session  4", "Rules  5"]
    );
    assert_eq!(sections[0]["p"]["on"], true);
    let writing = keyed(layout, "detail0").to_string();
    assert!(writing.contains("Send to the group") && !o.to_string().contains("Antigravity has no category breakdown"));

    app.on_msg(Msg::HelpSection(1));
    let view = app.view();
    let panels = view.regions()[2].unwrap().to_json().to_string();
    assert!(panels.contains(r#"{"t":"ctrl+t","s":"key"}"#) && panels.contains(r#"{"t":"ctrl+d","s":"key"}"#));
    app.on_msg(Msg::HelpSection(2));
    let view = app.view();
    let permission = view.regions()[2].unwrap().to_json().to_string();
    assert!(permission.contains(r#"{"t":"Ctrl+X","s":"key"}"#) && permission.contains("Deny"));
    app.on_msg(Msg::HelpSection(4));
    let view = app.view();
    let members = view.regions()[2].unwrap().to_json().to_string();
    assert!(members.contains("Antigravity has no category breakdown") && members.contains(" [platform]"));
    assert!(!members.contains("Browse what you sent"));

    app.on_msg(Msg::HelpSection(u16::MAX));
    let rules = serde_json::Value::from(app.paths.data.join(crate::rules::FILE).display().to_string()).to_string();
    let allowed = serde_json::Value::from(app.paths.data.join(crate::runtime::member::permissions::ALLOWED).display().to_string()).to_string();
    let view = app.view();
    let help = view.regions()[2].unwrap().to_json().to_string();
    assert!(help.contains(&rules) && help.contains(&allowed) && help.contains("refuses a member's tool call") && help.contains("Bash | git stash pop"));
    app.tsp_input(Input::Key(Key::named("escape")), "s1", &mut true);
    assert!(app.panel.is_none());
}

#[test]
fn help_arrows_choose_a_section_without_recalling_history() {
    let mut app = app();
    app.tern = true;
    app.input.set("sent before".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.input.set("unsent draft".into());
    app.panel = Some((Panel::Keys, 20));
    app.on_msg(Msg::Keys);
    app.on_msg(Msg::Keys);
    assert!(app.panel == Some((Panel::Keys, 0)));
    for (key, expected) in [("up", Some(0)), ("down", Some(1)), ("down", Some(2)), ("up", Some(1)), ("escape", None)] {
        app.tsp_input(Input::Key(Key::named(key)), "s1", &mut true);
        assert!(app.panel == expected.map(|i| (Panel::Keys, i)), "{key}");
        assert_eq!(app.input.text(), "unsent draft");
    }
    assert!(app.recall(&KeyEvent::from(KeyCode::Up)));
    assert_eq!(app.input.text(), "sent before");
}
