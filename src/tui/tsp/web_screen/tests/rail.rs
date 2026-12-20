use super::*;
use crate::tui::Panel;
use tern_sdk::{reconcile::Doc, wire};

pub(super) fn check_first_screen() {
    let now = Instant::now();
    let mut app = App::offline(&[]);
    app.tern = true;
    assert!(app.first_screen() && app.head.is_empty() && app.agents.is_empty());
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
    let recording = paper_kite_frame(&mut browser, &tab, &mut app, now, "dock.line.bar.extras");
    let frame = read_frame(&recording);
    let dock = &frame["ops"].as_array().unwrap().iter().find(|op| op[0] == "add" && op[1] == "dock").unwrap()[4];
    let extras = &["dock.line", "dock.line.bar", "dock.line.bar.extras"]
        .into_iter()
        .fold(dock, |parent, id| parent["c"].as_array().unwrap().iter().find(|v| v["id"] == id).unwrap())["c"];
    let mut keys = Vec::new();
    for node in extras.as_array().unwrap() {
        keys.push(node["id"].as_str().unwrap().rsplit('.').next().unwrap());
        assert!(node["p"].get("count").is_none(), "{node}");
    }
    // The browser orders these eight segments and inserts the local Notifications switch.
    assert_eq!(keys, ["folder", "unread", "head", "crew", "spend", "tasks", "keys", "tape"]);
    assert!(!extras.to_string().contains("0 members"));
    save_paper_kite("paper-kite-rail-first", &recording);

    for (key, panel, id, marker) in [
        ("unread", Some(Panel::Inbox), "inbox", "Nothing for you yet"),
        ("tasks", Some(Panel::Tasks), "board", "collab.view.tasks"),
        ("crew", Some(Panel::Members), "members", "No members yet"),
        ("head", Some(Panel::Branch), "branch-screen", "No branch history yet"),
        ("spend", Some(Panel::Spend), "spend", "0 active days · longest streak 0 days"),
        ("keys", Some(Panel::Keys), "keys", "Help"),
        ("tape", None, "tape", "layer.tape.tape"),
    ] {
        tab.event(json!({"ev":"action","sf":frame["sf"],"id":format!("dock.line.bar.extras.{key}"),"act":"click"}));
        wake_loop(&mut browser, &mut app, &events, |_, app| panel.map_or(app.tape, |p| app.panel.is_some_and(|(open, _)| p == open)));
        let recording = record_paper_kite(&mut app, now, Path::new(PROJECT));
        let text = String::from_utf8_lossy(&recording);
        assert!(text.contains(&format!("\"layer.{id}\"")) && text.contains(marker), "{key}: {text}");
        save_paper_kite(&format!("paper-kite-rail-first-{key}"), &recording);
        app.on_msg(Msg::ClosePanel);
    }
}

#[test]
fn web_tasks_change_uses_the_selected_task_on_the_browser_surface() {
    let now = Instant::now();
    let mut app = App::offline(&[]);
    app.submit("/task Read the summary");
    app.panel = Some((Panel::Tasks, 0));
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
    let id = "layer.board.tasks";
    let frame = read_frame(&paper_kite_frame(&mut browser, &tab, &mut app, now, id));
    tab.ack(&frame);
    tab.event(json!({"ev":"action","sf":frame["sf"],"id":id,"act":"detail","value":1}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.task_detail == Some(1));
    let detail = read_frame(&paper_kite_frame(&mut browser, &tab, &mut app, now, "editTitle"));
    tab.ack(&detail);
    tab.event(json!({"ev":"action","sf":frame["sf"],"id":id,"act":"change","value":{
        "id":1,"request":"edit-summary","mode":"edit","title":{"base":"Read the summary","value":"Read the revised summary"}
    }}));
    wake_loop(&mut browser, &mut app, &events, |_, app| {
        app.hub.try_read(|s| s.task(1).is_ok_and(|r| r.is_some_and(|t| t.2 == "Read the revised summary"))) == Some(true)
    });
    let recording = paper_kite_frame(&mut browser, &tab, &mut app, now, "changeResult");
    let text = String::from_utf8_lossy(&recording);
    assert!(text.contains("\"changeResult\"") && text.contains("Edited task 1.") && text.contains("edited the title"), "{text}");
}

fn read_frame(recording: &[u8]) -> Value {
    let text = std::str::from_utf8(recording).unwrap();
    serde_json::from_str(text.split_once("\x1b_tsp;f;").unwrap().1.split_once("\x1b\\").unwrap().0).unwrap()
}

#[test]
#[ignore = "measure on a quiet core"]
fn web_first_rail_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let now = Instant::now();
    let mut app = App::offline(&[]);
    app.tern = true;
    let (browser, _) = browser(&WebScreenInbox::default());
    if let Some(dir) = paper_kite_dir() {
        let record_tern = |app: &App| {
            let doc = Doc::from_view(app.view_for_tern(None, now)).unwrap();
            let frame = wire::Frame { sf: "s1".into(), s: 1, ops: Doc::default().ops(&doc, "s1") };
            serde_json::to_vec(&frame).unwrap()
        };
        let mut normal = App::offline(&["cedar"]);
        normal.tern = true;
        normal.head = "main".into();
        let row = normal.entry("cedar", None, crate::tui::Kind::Text, "Ready".into(), String::new());
        normal.entries[row].at = "10:00:00".into();
        let web_len = |app: &mut App| record_paper_kite(app, now, Path::new(PROJECT)).len();
        let sizes = [web_len(&mut app), web_len(&mut normal)];
        for (name, app) in [("first", &app), ("normal", &normal)] {
            std::fs::write(dir.join(format!("rail-tern-{name}-{}.json", sizes[0])), record_tern(app)).unwrap();
        }
        println!("Web bytes (first, normal): {sizes:?}");
    }
    app.surface.browser = true;
    let frame = || Doc::from_view(app.view_for_web(None, now, &browser.bar)).unwrap();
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
