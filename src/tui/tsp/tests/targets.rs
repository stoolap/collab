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
