use super::*;
use tern_sdk::{reconcile::Doc, wire};

const STATES: [(&str, &str); 4] =
    [("empty", ""), ("picked", "/vote 1 2 Parents also represent open work."), ("none", "/vote 1 3 "), ("reason", "/vote 1 3 Count only work that can start.")];

fn scene() -> App {
    let mut app = App::offline(&["cedar", "finch", "moss"]);
    app.tern = true;
    app.head = "main".into();
    app.hub.set_person("robin");
    app.hub.set_roster(vec!["cedar".into(), "finch".into(), "moss".into()]);
    let mut out = String::new();
    app.hub.open_poll("cedar", "Where does the Tasks count come from?", &["Rows the list draws", "Every open task, parents too"], i64::MAX, &mut out).unwrap();
    app.hub.vote(1, "finch", "2", "", &mut out).unwrap();
    app
}

fn initial_frame(view: super::View<Msg>) -> Vec<u8> {
    let doc = Doc::from_view(view).unwrap();
    let frame = wire::Frame { sf: "s1".into(), s: 1, ops: Doc::default().ops(&doc, "s1") };
    wire::encode("f", &[], &serde_json::to_vec(&frame).unwrap(), 65536, "1")
}

#[test]
fn paper_kite_poll_scenes() {
    if paper_kite_dir().is_none() {
        return;
    }
    let now = Instant::now();
    for (name, input) in STATES {
        let mut app = scene();
        app.input.set(input.into());
        let recording = record_paper_kite(&mut app, now, Path::new(PROJECT));
        save_paper_kite(&format!("paper-kite-poll-{name}"), &recording);
    }
}

#[test]
#[ignore = "measure on a quiet core"]
fn web_poll_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = scene();
    app.surface.browser = true;
    app.input.set(STATES[1].1.into());
    let now = Instant::now();
    if let Some(dir) = paper_kite_dir() {
        let web = initial_frame(app.view_for_web(None, now, &[]));
        let size = web.len();
        std::fs::write(dir.join(format!("poll-web-{size}.tsp")), web).unwrap();
        app.surface.browser = false;
        for (name, input) in STATES {
            app.input.set(input.into());
            let tern = initial_frame(app.view_for_tern(None, now));
            std::fs::write(dir.join(format!("poll-tern-{name}-{size}.tsp")), tern).unwrap();
        }
        app.surface.browser = true;
        app.input.set(STATES[1].1.into());
    }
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
