use super::*;

pub(super) fn scene() -> App {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    let entry = app.entry("pebble", Some(1), Kind::Text, "I checked the export headers.".into(), String::new());
    app.entries[entry].at = "09:15".into();
    app.filter = Filter::Agent(1);
    app.input.set("@finch Have you seen the report?".into());
    app
}

#[test]
#[ignore = "export the Tern filter capture outside the worktree"]
fn stream_filter_tern_capture() {
    let dir = Path::new(&std::env::var_os("COLLAB_STREAM_FILTER_TERN").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let _ = record(&dir.join("stream-filter.jsonl"), &mut scene());
}

#[test]
#[ignore = "measure a browser frame with the stream filtered to a member"]
fn stream_filter_web_frame_cost() {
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
