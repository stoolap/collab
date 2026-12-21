use super::*;
use crate::app::{Kind, ToolState};

fn scene() -> App {
    let mut app = App::offline(&["finch", "pebble"]);
    let tool = app.entry("finch", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nsrc\nweb\n".into());
    app.entries[tool].took = Some(Duration::from_secs(2));
    for (name, count) in [
        ("/status", 12),
        ("/help", 6),
        ("/model", 5),
        ("/login", 5),
        ("/stop", 5),
        ("/copy", 4),
        ("/recap", 4),
        ("/check", 3),
        ("/context", 3),
        ("/task", 2),
        ("/assign", 2),
        ("/poll", 2),
    ] {
        for _ in 0..count {
            app.used(name);
        }
    }
    app.submit("/uses");
    app
}

#[test]
fn command_use_card_is_standalone_in_web_and_tern() {
    let mut app = scene();
    let now = Instant::now();
    for web in [false, true] {
        app.surface.browser = web;
        let view = if web { app.view_for_web(None, now, &[]) } else { app.local_tern_view(None, now) };
        let main = view.regions()[0].unwrap().to_json();
        let nodes = main["c"].as_array().unwrap();
        let tool = nodes.iter().position(|n| n["k"] == "tool").unwrap();
        let wrapper = &nodes[tool + 1];
        assert!(wrapper["p"].get("chatPart").is_none());
        let card = &wrapper["c"][0];
        assert_eq!(card["k"], "card", "{main}");
        assert!(card["p"].get("chatPart").is_none());
        let child = |key: &str| card["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == key).unwrap();
        assert_eq!(child("rank.0")["c"][1]["p"]["value"], 1.0);
        assert_eq!(child("rank.1")["c"][1]["p"]["value"], 0.5);
        assert!(child("rank.9").to_string().contains("/task"));
        let more = child("more").to_string();
        assert!(more.contains("/assign 2") && more.contains("/poll 2") && more.contains("/uses 1"), "{more}");
        assert!(!more.contains("/task"), "{more}");
        let never = child("never-names").to_string();
        assert!(never.contains("/quit") && !never.contains("/status"));
    }
    let mut empty = App::offline(&[]);
    empty.uses();
    assert!(empty.view().regions()[0].unwrap().to_json().to_string().contains("No command used yet"));
}

#[test]
fn paper_kite_command_use_scene() {
    use ratatui::{TerminalOptions, Viewport, backend::CrosstermBackend, layout::Rect};

    let Some(dir) = paper_kite_dir() else { return };
    let mut app = scene();
    let now = Instant::now();
    let root = tempfile::tempdir().unwrap();
    let (mut browser, tab, _) = paper_kite_tab(&mut app, root.path());
    let wire = paper_kite_frame(&mut browser, &tab, &mut app, now, "Command use");
    save_paper_kite("paper-kite-command-use", &wire);

    let (_tab, terminal, _) = Tab::new("tern", 128, 110);
    let mut native = Session::with_terminal(terminal, super::super::super::options().record(Some(dir.join("command-use-tern.jsonl")))).unwrap().unwrap();
    let sf = native.open(SurfaceOptions::inline()).unwrap();
    native.stylesheet(sf, "collab", Some(super::super::super::SHEET)).unwrap();
    app.tern = true;
    native.render(sf, app.local_tern_view(None, now)).unwrap();
    native.close().unwrap();

    app.tern = false;
    let app = crate::tui::TerminalApp::new(app);
    let options = TerminalOptions { viewport: Viewport::Fixed(Rect::new(0, 0, 110, 38)) };
    let mut ansi = Vec::new();
    let mut term = ratatui::Terminal::with_options(CrosstermBackend::new(&mut ansi), options).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    drop(term);
    std::fs::write(dir.join("command-use-terminal.ansi"), ansi).unwrap();
}

#[test]
#[ignore = "measure on a quiet core"]
fn command_use_frame_cost() {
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
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}
