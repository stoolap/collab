use super::*;
use crate::runtime::hub::Posted;

fn post(app: &mut App, id: i64, author: &str, body: &str, for_me: bool) -> usize {
    app.posted(Posted {
        id,
        author: author.to_owned(),
        kind: if for_me { "answer" } else { "say" }.into(),
        body: body.into(),
        mentions: if for_me { vec![app.opts.human.clone()] } else { Vec::new() },
        about: Default::default(),
    });
    let i = app.entries.len() - 1;
    app.entries[i].at = "23:41".into();
    i
}

pub(super) fn scene() -> App {
    let mut app = App::offline(&["bob", "carol"]);
    let me = app.opts.human.clone();
    let prompt = "Make the new bubble easier to read in both themes.";
    let i = app.entry(&me, None, Kind::Mine, prompt.into(), prompt.into());
    app.entries[i].post = 10;
    app.entries[i].at = "23:40".into();
    post(&mut app, 11, "carol", "The ordinary member bubble stays grey.", false);
    post(
        &mut app,
        12,
        "bob",
        &format!("@{me} re #10 (\"Make the new bubble easier to read in both themes.\"): The `preview` is ready. See [the notes](https://example.test/notes)."),
        true,
    );
    post(&mut app, 13, "carol", &format!("@{me} re #10 (\"{}…\"): A long quote stays on one line.", "W".repeat(60)), true);
    post(&mut app, 14, "bob", &format!("@{me} Did you see the preview?"), true);
    post(&mut app, 15, "carol", &format!("@{me} re #10: | State | Result |\n| --- | --- |\n| Ready | Passed |"), true);
    app
}

#[test]
#[ignore = "export the addressed chat Tern recording outside the worktree"]
fn addressed_tern_capture() {
    let dir = Path::new(&std::env::var_os("COLLAB_ADDRESSED_TERN").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let _ = record(&dir.join("addressed.jsonl"), &mut scene());
}

#[test]
#[ignore = "measure the addressed chat Web frame on a quiet core"]
fn addressed_web_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let mut app = scene();
    app.tern = true;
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

#[test]
fn web_addressed_posts_keep_the_copy_head_and_do_not_change_tern() {
    let mut app = scene();
    let reply = |app: &App, id| {
        let i = app.entries.iter().position(|e| e.post == id).unwrap();
        app.transcript_node(i, false, false, false).to_json()
    };
    let md = |row: &Value| row["c"].as_array().unwrap().iter().find(|node| node["k"] == "md").unwrap()["p"].clone();
    let tern = reply(&app, 12);
    let original = md(&tern);
    assert_eq!(original["role"], FOR_ME);

    app.surface.browser = true;
    let web = reply(&app, 12);
    let clean = md(&web);
    assert_eq!(web["p"]["forMe"], true);
    assert_eq!(web["p"]["status"], "for you");
    assert_eq!(web["p"]["replyQuote"], "Make the new bubble easier to read in both themes.");
    assert_eq!(clean["text"], "The `preview` is ready. See [the notes](https://example.test/notes).");
    assert!(clean.get("role").is_none());
    assert_eq!(format!("{}{}", web["p"]["replyHead"].as_str().unwrap(), clean["text"].as_str().unwrap()), original["text"]);
    assert!(reply(&app, 11)["p"].get("forMe").is_none());
    let plain = reply(&app, 14);
    assert_eq!(plain["p"]["forMe"], true);
    assert!(plain["p"].get("replyQuote").is_none());
    assert_eq!(reply(&app, 15)["p"]["replyQuote"], web["p"]["replyQuote"]);
    assert_eq!(reply(&app, 15)["p"]["variant"], "auto");

    post(&mut app, 20, "bob", "@robin re #999: No local quote.", true);
    assert_eq!(reply(&app, 20)["p"]["replyQuote"], "#999");
    post(&mut app, 21, "bob", "@robin @carol re #10: Both should see this.", true);
    let multi = reply(&app, 21);
    assert!(multi["p"].get("replyHead").is_none() && multi["p"].get("replyQuote").is_none());
    assert!(md(&multi)["text"].as_str().unwrap().starts_with("@robin @carol"));
    post(&mut app, 22, "bob", "@robin re #10 missing colon", true);
    assert!(reply(&app, 22)["p"].get("replyHead").is_none());

    app.surface.browser = false;
    assert_eq!(serde_json::to_vec(&reply(&app, 12)).unwrap(), serde_json::to_vec(&tern).unwrap());
}
