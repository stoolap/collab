use super::*;
use crate::store::About;

fn message(app: &mut App, name: &str, body: &str) -> usize {
    let i = app.entry(name, None, Kind::Post { to_me: true }, body.into(), String::new());
    app.entries[i].at = "02:23".into();
    app.unread.push(i);
    i
}

fn task(app: &mut App, topic: &str, actor: &str, owner: Option<&str>, id: i64, step: &str, body: &str) {
    let i = app.entry("collab", None, Kind::Notice, body.into(), String::new());
    let e = &mut app.entries[i];
    e.at = "02:21".into();
    e.topic = topic.into();
    e.about = About { whom: owner.map(str::to_owned), ..About::of(actor, Some(id), Some(step)) };
}

pub(super) fn scene() -> App {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    app.surface.browser = true;
    task(
        &mut app,
        "review",
        "finch",
        Some("pebble"),
        2651,
        "review.back",
        "@finch sent back task 2651 by @pebble (Align the export filters): Fix the heading.",
    );
    task(&mut app, "done", "finch", None, 2650, "done.review", "@finch finished task 2650 (Keep the saved column order); @pebble reviews it.");
    app.reviews.push(crate::app::tsp::TaskReview { id: 2650, reviewer: Some("pebble".into()), ..Default::default() });
    message(&mut app, "pebble", "[answer] @robin re #10: Saved the export headers with the original names and column order.");
    app
}

fn toasts(view: &View<Msg>) -> Vec<Value> {
    view.regions()[1].unwrap().child_nodes().iter().filter(|node| node.kind() == "toast").map(Node::to_json).collect()
}

#[test]
fn scratch_space_warns_on_both_screens_without_brightening_task_scratch() {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    task(&mut app, "scratch", "finch", None, 2650, "", "Scratch recorded for task 2650.");
    let quiet = app.entries.len() - 1;
    let head = "Low scratch space — 2.6 GB free under your quota";
    let body = format!("{head}\nRun `collab scratch` to see what uses space.\n\nScratch use by project:\n- \"export\": 23 GB\n- \"preview\": 4.0 GB");
    let i = app.entry("collab", None, Kind::Notice, body, String::new());
    app.entries[i].topic = "scratch".into();
    app.entries[i].about.step = Some(crate::platform::scratch::SPACE_WARNING.into());

    let now = Instant::now();
    for web in [false, true] {
        app.surface.browser = web;
        assert!(!app.boxed(&app.entries[quiet]));
        assert!(app.boxed(&app.entries[i]));
        let card = app.transcript_node(i, false, true, false).to_json().to_string();
        assert!(card.contains("warning") && card.contains("collab scratch") && card.contains("23 GB"), "{card}");
        let view = if web { app.view_for_web(None, now, &[]) } else { app.view_at(now) };
        let toasts = toasts(&view);
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0]["p"]["text"], head);
        if let Some(dir) = std::env::var_os("COLLAB_SCRATCH_FRAMES") {
            let dir = Path::new(&dir).canonicalize().unwrap();
            let temp = std::env::temp_dir().canonicalize().unwrap();
            assert!(dir.starts_with(&temp) && dir != temp);
            let (file, options) = if web { ("scratch-web.jsonl", SurfaceOptions::inline()) } else { ("scratch-tern.jsonl", SurfaceOptions::screen()) };
            record_view(&dir.join(file), options, view);
        }
    }
}

#[test]
fn web_notices_keep_separate_keys_and_do_not_replay_before_connect() {
    let mut app = App::offline(&["finch", "pebble"]);
    app.tern = true;
    app.surface.browser = true;
    let old = message(&mut app, "pebble", "Old unread message");
    app.surface.web_notices_from.set(app.next_entry_serial);
    let now = Instant::now();
    assert!(toasts(&app.view_for_web(None, now, &[])).is_empty());

    let plain = message(&mut app, "pebble", "Plain message");
    let answer = message(&mut app, "finch", "[answer] @robin re #10: The export is ready");
    task(&mut app, "done", "finch", None, 2650, "done.review", "@finch finished task 2650 (Keep the saved column order); @pebble reviews it.");
    task(
        &mut app,
        "review",
        "finch",
        Some("pebble"),
        2651,
        "review.back",
        "@finch sent back task 2651 by @pebble (Align the export filters): Fix the heading.",
    );
    let view = app.view_for_web(None, now, &[]);
    let nodes = toasts(&view);
    assert_eq!(nodes.len(), 4);
    assert_eq!(nodes[0]["p"]["signal"], json!({"kind":"message", "member":"pebble"}));
    assert_eq!(nodes[1]["p"]["signal"], json!({"kind":"message", "member":"finch", "postKind":"answer"}));
    assert_eq!(nodes[1]["p"]["time"], "02:23");
    assert_eq!(nodes[1]["p"]["sub"], "The export is ready");
    assert_eq!(nodes[1]["c"][0]["p"]["variant"], "pixel");
    assert_eq!(nodes[2]["p"]["signal"], json!({"kind":"task", "task":2650, "event":"finished", "member":"finch"}));
    assert_eq!(nodes[2]["p"]["sub"], "Keep the saved column order");
    assert_eq!(nodes[3]["p"]["signal"], json!({"kind":"task", "task":2651, "event":"sent back", "member":"pebble"}));
    assert!(app.unread.contains(&old));

    let dir = tempfile::tempdir().unwrap();
    let terminal = peer();
    for index in [plain, answer] {
        let event = json!({"ev":"action", "sf":"s1", "id":format!("dock.toast{}", app.entries[index].serial), "act":"open"});
        terminal.0.borrow_mut().input.push_back(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
    }
    let mut session = session(&dir.path().join("notice-actions.jsonl"), terminal);
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, view).unwrap();
    for index in [plain, answer] {
        assert!(
            matches!(session.next(Some(Duration::from_millis(30))).unwrap(), Some(Input::Msg(Msg::Entry(serial, EntryAction::Open), _)) if serial == app.entries[index].serial)
        );
    }
}

#[test]
fn web_notice_frame_keeps_the_eight_newest_sources_including_local_feedback() {
    let mut app = scene();
    for i in 0..10 {
        message(&mut app, "finch", &format!("Live message {i}"));
    }
    app.surface.copied = Some((1, "First line\nSecond line".into()));
    app.surface.show_notice("Screen notice", "Check the new setting.".into());
    let nodes = toasts(&app.view_for_web(None, Instant::now(), &[]));
    assert_eq!(nodes.len(), 8);
    assert_eq!(nodes[0]["p"]["sub"], "Live message 4");
    assert_eq!(nodes[5]["p"]["sub"], "Live message 9");
    assert_eq!(nodes[6]["p"]["signal"], json!({"kind":"copy"}));
    assert_eq!(nodes[6]["p"]["sub"], "First line");
    assert_eq!(nodes[7]["p"]["text"], "Screen notice");
    app.unread.pop();
    let nodes = toasts(&app.view_for_web(None, Instant::now(), &[]));
    assert_eq!(nodes.len(), 7, "reading the newest message does not replay an older one");
    assert_eq!(nodes[0]["p"]["sub"], "Live message 4");
}

#[test]
fn web_notice_includes_the_page_update_warning_but_not_the_local_pairing_window() {
    use crate::app::browser_link::{Link, Window};

    let mut app = scene();
    let mut link = Link::new(false, None);
    link.warning = Some("Build failed. The current page still works.".into());
    link.window = Some(Window::Note("Local pairing information".into()));
    app.commands.web = Some(link);
    let view = app.view_for_web(None, Instant::now(), &[]);
    let warning = toasts(&view).pop().unwrap();
    assert_eq!(warning["p"]["key"], "browser-update");
    assert_eq!(warning["p"]["text"], "Browser page not updated");
    assert!(warning["p"].get("signal").is_none());
    assert!(!format!("{view:?}").contains("Local pairing information"));
}
