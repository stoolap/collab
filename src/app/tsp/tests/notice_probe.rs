use super::*;
use crate::store::About;

fn scene(browser: bool) -> App {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    app.surface.browser = browser;
    for task in 41..45 {
        let i = app.entry("collab", None, Kind::Notice, format!("@finch approved task {task} by @pebble (Save the export): Ready."), String::new());
        let e = &mut app.entries[i];
        e.at = "02:21".into();
        e.topic = "review".into();
        e.about = About { whom: Some("pebble".into()), ..About::of("finch", Some(task), Some("review.approve")) };
        let i = app.entry("pebble", None, Kind::Post { to_me: true }, format!("[answer] @robin re #{task}: The export is ready."), String::new());
        app.entries[i].at = "02:23".into();
        app.unread.push(i);
    }
    app.surface.copied = Some((1, "A saved export\nThe header is unchanged.".into()));
    app.surface.show_notice("Settings saved", "The next session uses them.".into());
    app
}

#[test]
#[ignore = "measure the populated Web notice frame"]
fn web_notice_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let app = scene(true);
    let now = Instant::now();
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse::<usize>().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, start.elapsed().as_nanos());
}

#[test]
#[ignore = "capture Tern notice output outside the worktree"]
fn tern_notice_capture() {
    let dir = std::path::PathBuf::from(std::env::var_os("COLLAB_NOTICE_TERN").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let input = [b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"tern\",\"apc\":65536,\"credits\":1000000,\"cols\":100}\x1b\\".to_vec()].into();
    let peer = Rc::new(RefCell::new(Peer { input, ..Peer::default() }));
    let (tx, _rx) = mpsc::sync_channel(0);
    let mut session = Session::with_terminal(Fake(peer, tx, None), options().record(Some(dir.join("notices.jsonl")))).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::screen()).unwrap();
    session.render(sf, scene(false).view_for_tern(None, Instant::now())).unwrap();
    session.close().unwrap();
}
