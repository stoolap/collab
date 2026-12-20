use super::*;
use crate::runtime::agents::Status;
use crate::tui::{KeyCode, KeyEvent, KeyModifiers};
use tern_sdk::reconcile::Doc;

const OLDER: &str = "@cedar Check the export header against the previous batch before comparing the files.";
const LATEST: &str = "@pebble Keep the second report with the sample so we can check the totals again.";
const REPLY: &str = "@cedar re #7 (\"Keep the header\"): Check the report totals before exporting the file.\nKeep the original too.";
const MEMBERS: &[&str] = &["cedar", "pebble"];

fn scene(members: &[&str], messages: [&str; 2]) -> (App, Instant, [i64; 2]) {
    let mut app = App::offline(members);
    app.head = "main".into();
    let now = Instant::now();
    for agent in &mut app.agents {
        agent.status = Status::Working;
        agent.since = Some(now);
    }
    let (posts, received) = mpsc::channel();
    app.hub.set_listener(posts);
    let ids = messages.map(|text| {
        let id = app.hub.post("robin", "say", text).unwrap();
        app.posted(received.try_recv().unwrap());
        app.entries.last_mut().unwrap().at = "09:05:00".into();
        id
    });
    (app, now, ids)
}

#[test]
fn paper_kite_queued_scene() {
    let (mut app, now, _) = scene(MEMBERS, [OLDER, LATEST]);
    let root = tempfile::tempdir().unwrap();
    let stream = record_paper_kite(&mut app, now, root.path());
    assert!(String::from_utf8_lossy(&stream).contains(screen_role!(true, "queue.item")));
    save_paper_kite("paper-kite-queued", &stream);

    if let Some(dir) = std::env::var_os("COLLAB_WEB_TODAY_DIR") {
        let (mut browser, tab, _) = paper_kite_tab(&mut app, root.path());
        browser.state.member_bar_peek = Some(("pebble".into(), true));
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, screen_role!(true, "tray.peek"));
        save_paper_kite("paper-kite-queued-member", &stream);
        let (mut one, then, _) = scene(&["cedar"], [OLDER, REPLY]);
        save_paper_kite("paper-kite-queued-one", &record_paper_kite(&mut one, then, root.path()));
        let (mut crowd, then, _) = scene(&["cedar", "pebble", "juniper", "longleaf", "cottonwood", "ponderosa", "silver-maple"], [OLDER, LATEST]);
        save_paper_kite("paper-kite-queued-crowd", &record_paper_kite(&mut crowd, then, root.path()));
        // save_paper_kite has checked the output directory.
        let record = Path::new(&dir).join("paper-kite-queued-tern.jsonl");
        let (_tab, terminal, _) = Tab::new("tern", 128, 100);
        let mut session = Session::with_terminal(terminal, super::super::super::options().record(Some(record))).unwrap().unwrap();
        let surface = session.open(SurfaceOptions::inline()).unwrap();
        session.stylesheet(surface, "collab", Some(super::super::super::SHEET)).unwrap();
        app.tern = true;
        session.render(surface, app.local_tern_view(None, now)).unwrap();
        session.close().unwrap();
    }
}

#[test]
fn web_queue_has_one_take_back_per_editable_post_and_keeps_the_shortcut() {
    let table_reply = "@cedar re #7: | A | B |";
    let (mut app, now, [older, _]) = scene(MEMBERS, [table_reply, REPLY]);
    let queue = |view: View<Msg>, browser| {
        view.regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|node| node.props().get("role").is_some_and(|role| role == screen_role!(browser, "queue")))
            .unwrap()
            .to_json()
    };
    let web = |app: &App| queue(app.view_for_web(None, now, &[]), true);
    let items = web(&app);
    for (i, row) in items["c"].as_array().unwrap().iter().enumerate() {
        let row = row["c"].as_array().unwrap();
        assert_eq!(row.len(), 5);
        assert_eq!(row[0]["p"]["name"], "clock");
        assert_eq!(row[1]["p"]["text"], "Waits for @cedar @pebble");
        assert_eq!(row[1]["p"]["spans"], json!([{"t": "Waits for ", "s": "muted"}, {"t": "@cedar @pebble"}]));
        assert_eq!(row[2]["p"]["text"], ["| A | B |", "Check the report totals before exporting the file."][i]);
        assert_eq!(row[3]["p"]["icon"], "steer");
        assert_eq!(row[4]["p"]["icon"], "pencil-edit");
        assert_eq!(row[4]["p"]["title"], ["Edit: take it back to the composer", "Edit: take it back to the composer (Alt+Up)"][i]);
    }
    let tern = queue(app.view_for_tern(None, now), false);
    assert_eq!(tern["c"][0]["c"][0]["p"]["name"], "corner-down-right");
    assert_eq!(tern["c"][0]["c"][1]["p"]["text"], table_reply);
    assert_eq!(tern["c"][1]["c"][1]["p"]["text"], REPLY.lines().next().unwrap());
    assert_eq!(tern["c"][1]["c"][2]["p"]["text"], "waits for @cedar @pebble");
    assert_eq!(tern["c"][0]["c"][3]["p"]["icon"], "send");
    assert_eq!(tern["c"][0]["c"][4]["p"]["icon"], "x");
    assert_eq!(tern["c"][1]["c"][4]["c"][0]["p"]["keys"], json!(["alt", "up"]));
    assert_eq!(tern["c"][1]["c"][4]["c"][1]["p"]["text"], "Edit");

    // The older post can still wait for cedar after pebble has read it in the group.
    let pebble = app.hub.join("pebble").unwrap();
    app.hub.set_seen(pebble, older);
    assert_eq!(web(&app)["c"][0]["c"].as_array().unwrap().len(), 4);
    assert!(app.edit_queued(&KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)));
    assert_eq!(app.input.text(), REPLY);
    assert_eq!(app.queued().iter().map(|row| row.0).collect::<Vec<_>>(), [older]);

    let empty_reply = "@cedar re #7:";
    let (app, _, _) = scene(MEMBERS, [empty_reply, LATEST]);
    let items = web(&app);
    assert_eq!(items["c"][0]["c"][2]["p"]["text"], empty_reply);
    assert_eq!(items["c"][1]["c"][2]["p"]["text"], LATEST);
}

#[test]
#[ignore = "measure on a quiet core"]
fn web_queued_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let (app, now, _) = scene(MEMBERS, [OLDER, LATEST]);
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}
