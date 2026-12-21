use super::*;
use crate::tui::Panel;
use tern_sdk::reconcile::Doc;

fn scene() -> App {
    let mut app = App::offline(&["cedar", "finch", "moss", "pebble", "juniper", "reed", "wren", "ash", "birch", "willow"]);
    app.panel = Some((Panel::Spend, 0));
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.contexts.extend((0..24).map(|turn| 15_000 + (i as u64 * 9_000) + (turn * (4 + i as u64) % 31) * 1_300));
    }
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    app
}

#[test]
fn paper_kite_usage_chart_scene() {
    let mut app = scene();
    let now = Instant::now();
    let root = tempfile::tempdir().unwrap();
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root.path());
    for (name, click, count) in [("all", None, 0), ("one", Some(0), 1), ("two", Some(1), 2), ("last", Some(0), 1), ("reset", Some(1), 0)] {
        if let Some(index) = click {
            tab.event(json!({"ev":"action", "sf":"s1", "id":format!("layer.spend.context-legend.{index}"), "act":"click"}));
            wake_loop(&mut browser, &mut app, &events, |_, app| app.context_selection().len() == count);
        }
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, "layer.spend.contexts");
        let wire = String::from_utf8_lossy(&stream);
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
        save_paper_kite(&format!("paper-kite-usage-{name}"), &stream);
    }
}

#[test]
fn paper_kite_usage_tabs_scene() {
    let mut app = crate::tui::preview::staged("spend").unwrap();
    for agent in &mut app.agents {
        agent.status = crate::tui::Status::Idle;
        agent.since = None;
    }
    app.input.set(String::new());
    app.limits.push(crate::runtime::member::Limit {
        name: format!("{}five_hour", crate::tui::OPENAI_LIMIT),
        used: 0.94,
        resets: chrono::Utc::now().timestamp() - 3600,
        status: String::new(),
    });
    let now = Instant::now();
    let root = tempfile::tempdir().unwrap();
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root.path());
    tab.event(json!({"ev":"resize", "cols":184, "cell":{"w":7.8,"h":18}}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.cols == 184 && b.state.web_cell_width == Some(7.8));
    let initial = paper_kite_frame(&mut browser, &tab, &mut app, now, "usageLayout");
    let ack = |browser: &mut Browser, app: &mut App, stream: &[u8]| {
        let wire = String::from_utf8_lossy(stream);
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(browser, app, &events, |b, _| b.last_ack >= seq);
    };
    ack(&mut browser, &mut app, &initial);
    tab.event(json!({"ev":"select", "sf":"s1", "id":"layer.spend.members", "item":"layer.spend.members.1"}));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.spend_detail == Some(1));
    let detail = paper_kite_frame(&mut browser, &tab, &mut app, now, "layer.spend.members.counts");
    ack(&mut browser, &mut app, &detail);
    for (width, cols) in [(768, 92), (390, 50)] {
        tab.event(json!({"ev":"resize", "cols":cols, "cell":{"w":7.8,"h":18}}));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.state.cols == cols);
        let resized = paper_kite_frame(&mut browser, &tab, &mut app, now, "activity-calendar.calendar");
        ack(&mut browser, &mut app, &resized);
        save_paper_kite(&format!("paper-kite-usage-tabs-{width}"), &resized);
    }
    tab.event(json!({"ev":"action", "sf":"s1", "id":"layer.spend", "act":"close"}));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.panel.is_none());
    let close = paper_kite_frame(&mut browser, &tab, &mut app, now, r#"["del","layer.spend"]"#);
    for (suffix, stream) in [("open", initial), ("detail", detail), ("close", close)] {
        save_paper_kite(&format!("paper-kite-usage-tabs-{suffix}"), &stream);
    }
}

#[test]
fn paper_kite_member_day_scene() {
    let mut app = App::offline(&["cedar", "finch"]);
    let db = app.hub.read(crate::store::Session::database);
    for task in 1..=3 {
        app.hub.post_about("collab", "merge", "Synthetic merge", &crate::store::About::of("cedar", Some(task), Some("merge.ok"))).unwrap();
    }
    let now = chrono::Utc::now().timestamp_millis();
    app.surface.day_history = super::super::super::member_day::History::seed(&db, now).unwrap();
    let root = tempfile::tempdir().unwrap();
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root.path());
    let at = Instant::now();
    let initial = paper_kite_frame(&mut browser, &tab, &mut app, at, "memberOfDay");
    let ack = |browser: &mut Browser, app: &mut App, stream: &[u8]| {
        let wire = std::str::from_utf8(stream).unwrap();
        let frame: Value = serde_json::from_str(wire.rsplit_once("\x1b_tsp;f;").unwrap().1.strip_suffix("\x1b\\").unwrap()).unwrap();
        tab.ack(&frame);
        wake_loop(browser, app, &events, |browser, _| browser.last_ack >= frame["s"].as_u64().unwrap());
    };
    ack(&mut browser, &mut app, &initial);
    tab.event(json!({"ev":"action", "sf":"s1", "id":"layer.member-bar", "act":"performance-day",
        "value":{"yesterday":now-90_000_000,"today":now-3_600_000,"tomorrow":now+82_800_000}}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.member_day.borrow().has_bounds());
    let award = paper_kite_frame(&mut browser, &tab, &mut app, at, r#""firstPass":3"#);
    ack(&mut browser, &mut app, &award);
    tab.event(json!({"ev":"action", "sf":"s1", "id":"layer.member-bar", "act":"open-performance"}));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.panel == Some((Panel::Spend, 0)));
    let usage = paper_kite_frame(&mut browser, &tab, &mut app, at, r#""initialTab":"Performance""#);
    for (name, stream) in [("initial", initial), ("award", award), ("usage", usage)] {
        save_paper_kite(&format!("paper-kite-member-day-{name}"), &stream);
    }
}

/// The page sends the day on its own, as it connects and at midnight.
/// That is not the person in the tab: the tab stays quiet while Tern has
/// the person, and a hidden tab stays hidden. Their own press counts.
#[test]
fn the_day_the_page_sends_is_not_a_press() {
    let mut app = App::offline(&["cedar", "finch"]);
    let root = tempfile::tempdir().unwrap();
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root.path());
    let initial = paper_kite_frame(&mut browser, &tab, &mut app, Instant::now(), "layer.member-bar");
    let wire = std::str::from_utf8(&initial).unwrap();
    let frame: Value = serde_json::from_str(wire.rsplit_once("\x1b_tsp;f;").unwrap().1.strip_suffix("\x1b\\").unwrap()).unwrap();
    tab.ack(&frame);
    wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= frame["s"].as_u64().unwrap());
    tab.event(json!({"ev":"visible", "sf":"s1", "visible":false}));
    wake_loop(&mut browser, &mut app, &events, |b, _| !b.visible());
    let now = chrono::Utc::now().timestamp_millis();
    tab.event(json!({"ev":"action", "sf":"s1", "id":"layer.member-bar", "act":"performance-day",
        "value":{"yesterday":now - 90_000_000, "today":now - 3_600_000, "tomorrow":now + 82_800_000}}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.member_day.borrow().has_bounds());
    assert!(browser.quiet(true, None), "the day made the tab look used");
    assert!(!browser.visible(), "the day showed a hidden tab");
    tab.event(json!({"ev":"action", "sf":"s1", "id":"layer.member-bar", "act":"open-performance"}));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.panel == Some((Panel::Spend, 0)));
    assert!(!browser.quiet(true, None) && browser.visible());
}

#[test]
fn paper_kite_usage_chart_tern_scene() {
    let Some(dir) = paper_kite_dir() else { return };
    let mut app = scene();
    app.tern = true;
    app.spend.context_menu = true;
    let record = dir.join("paper-kite-usage-tern.jsonl");
    let (_tab, terminal, _) = Tab::new("tern", 128, 100);
    let mut session = Session::with_terminal(terminal, super::super::super::options().record(Some(record))).unwrap().unwrap();
    let surface = session.open(SurfaceOptions::inline()).unwrap();
    session.stylesheet(surface, "collab", Some(super::super::super::SHEET)).unwrap();
    session.render(surface, app.local_tern_view(None, Instant::now())).unwrap();
    session.close().unwrap();
}

#[test]
#[ignore = "measure on a quiet core"]
fn usage_chart_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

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
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}
