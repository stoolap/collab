use super::*;

fn scene() -> App {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    app.agents[1].status = Status::Working;
    let entry = app.entry("pebble", Some(1), Kind::Text, "I checked the export headers.".into(), String::new());
    app.entries[entry].at = "09:15".into();
    app.on_msg(Msg::Open("pebble".into()));
    app
}

pub(super) fn browser_scene(state: &str, cols: u32) -> App {
    use crate::runtime::member::Init;

    let mut app = scene();
    app.surface.browser = true;
    app.surface.cols = cols;
    app.hub.set_role("pebble", Some(crate::runtime::hub::Role::Writer));
    let member = &mut app.agents[1];
    member.status = match state {
        "working" => Status::Working,
        "waiting" => Status::Asking,
        _ => Status::Idle,
    };
    if state != "idle" {
        member.since = Some(Instant::now() - Duration::from_secs(14));
        member.context = 55_200;
        member.window = 400_000;
        member.effort = Some("high".into());
        member.reported_usd = Some(4.91);
        member.init = Some(Init {
            model: "claude-opus-5-5".into(),
            version: "2.1.353".into(),
            mode: "auto".into(),
            servers: vec![("collab".into(), "connected".into()), ("docs".into(), "failed".into()), ("search".into(), "needs-auth".into())],
            ..Init::default()
        });
        app.branches.insert("pebble".into(), (0, 1));
        let mut board = String::new();
        app.hub
            .add_task("Compare the export headers and check which of the archived reports still use the old format", "robin", None, &[], i64::MAX, &mut board)
            .unwrap();
        app.hub.write(|store| store.claim(1, "pebble", &mut board)).unwrap();
    }
    for i in 1..10 {
        let entry = app.entry(
            "pebble",
            Some(1),
            Kind::Text,
            format!("Activity note {i}. The report preserves the saved headings and order of the original records."),
            String::new(),
        );
        app.entries[entry].at = "09:15".into();
    }
    app
}

#[test]
fn web_member_sheet_resolves_the_capsule_and_preserves_the_peek_detail() {
    use tern_sdk::reconcile::Doc;

    let mut app = browser_scene("working", 48);
    app.on_msg(Msg::MemberBarPeek { name: "pebble".into(), show: false });
    let view = app.view_for_web(None, Instant::now(), &[]);
    let layer = view.regions()[2].unwrap().child_nodes();
    let bar = layer.iter().find(|node| node.props()["key"] == "member-bar").unwrap();
    let overlay = layer.iter().find(|node| node.props()["key"] == "member").unwrap();
    let details = &overlay.child_nodes()[0];
    assert_eq!(details.props()["role"], "collab.view.member-details");
    assert_eq!(details.props()["memberCard"], "layer.member-bar.pebble");
    let info = &details.props()["detail"];
    let peek = bar.child_nodes().iter().find(|node| node.props()["key"] == "peek").unwrap();
    for key in ["task", "context", "cache", "cost", "branch"] {
        assert_eq!(info[key], peek.props()["detail"][key]);
    }
    assert!(info.get("calls").is_none());
    let session = details.child_nodes()[0].to_json();
    let session_text = session.to_string();
    assert!(session_text.contains("v2.1.353 · auto") && !session_text.contains("claude-opus-5-5"));
    let badges = session["c"][1]["c"].as_array().unwrap();
    assert_eq!(badges.iter().map(|badge| &badge["p"]["tone"]).collect::<Vec<_>>(), [&json!("success"), &json!("error"), &json!("warning")]);
    assert_eq!(badges[1]["p"]["text"], "docs failed");
    let doc = Doc::from_view(view).unwrap();
    let wire = serde_json::to_string(&Doc::new().ops(&doc, "s1")).unwrap();
    assert!(wire.contains("layer.member-bar.pebble.avatar"));
    assert!(wire.contains("layer.member.details.stream"));
}

#[test]
fn web_member_sheet_routes_its_actions_to_the_open_member() {
    let app = browser_scene("working", 48);
    let dir = tempfile::tempdir().unwrap();
    let terminal = peer();
    for action in ["steer", "stop", "close"] {
        let event = json!({"ev":"action", "sf":"s1", "id":"layer.member.details", "act": action});
        terminal.0.borrow_mut().input.push_back(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
    }
    let mut session = session(&dir.path().join("member-actions.jsonl"), terminal);
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view_for_web(None, Instant::now(), &[])).unwrap();
    assert!(matches!(session.next(Some(Duration::from_millis(30))).unwrap(), Some(Input::Msg(Msg::Steer(name), _)) if name == "pebble"));
    assert!(matches!(session.next(Some(Duration::from_millis(30))).unwrap(), Some(Input::Msg(Msg::Stop(name), _)) if name == "pebble"));
    assert!(matches!(session.next(Some(Duration::from_millis(30))).unwrap(), Some(Input::Msg(Msg::ClosePanel, _))));
}

#[test]
#[ignore = "export the member sheet capture outside the worktree"]
fn member_sheet_tern_capture() {
    let dir = Path::new(&std::env::var_os("COLLAB_MEMBER_SHEET_TERN").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let _ = record(&dir.join("member-sheet.jsonl"), &mut scene());
}

#[test]
#[ignore = "measure a browser frame with the member sheet open"]
fn member_sheet_web_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let mut app = scene();
    app.surface.browser = true;
    let now = Instant::now();
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, start.elapsed().as_nanos());
}
