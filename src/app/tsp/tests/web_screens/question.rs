use super::*;
use crate::app::question::Action;
use tern_sdk::reconcile::Doc;

pub(super) fn scene(kind: &str) -> App {
    let mut app = staged("question").unwrap();
    for entry in &mut app.entries {
        entry.at = "09:05".into();
    }
    let pending = &mut app.questions[0];
    let id = pending.id;
    match kind {
        "first" => {}
        "single" => pending.questions.truncate(1),
        "multi" => {
            pending.questions.remove(0);
            app.on_msg(Msg::Question(id, 0, Action::Toggle(0)));
        }
        "other" => {
            pending.questions.truncate(1);
            app.on_msg(Msg::Question(id, 0, Action::EditOther));
            app.paste_question("Write the report next to the source file.");
        }
        "second" => {
            app.on_msg(Msg::Question(id, 0, Action::Toggle(0)));
            app.on_msg(Msg::Question(id, 0, Action::Go(1)));
        }
        // every button of the card at once: the last question has a saved Other answer
        "saved" => {
            pending.questions.reverse();
            app.on_msg(Msg::Question(id, 0, Action::Toggle(0)));
            app.on_msg(Msg::Question(id, 0, Action::Go(1)));
            app.on_msg(Msg::Question(id, 1, Action::Other("Beside the source file.".into())));
        }
        // one question whose list is longer than the card, as collab stores it
        "long" => {
            app.on_msg(Msg::Question(id, 0, Action::Close));
            let questions =
                serde_json::from_value::<Vec<_>>(json!([{"header": "Storage", "question": "Where should the build write its results?", "options": [
                    {"label": "Text files", "description": "Easy to inspect and compare. Each run writes one file beside the source it measured."},
                    {"label": "Database", "description": "Keep structured results for later analysis. Each run adds rows to one table."},
                    {"label": "Standard output", "description": "Print the results and store nothing. The caller can save them."},
                    {"label": "Report page", "description": "Write one page with a chart for each result. It opens in a browser."},
                ]}]))
                .unwrap();
            app.hub.open_question("alice", &questions, || false).unwrap();
            app.refresh_questions();
        }
        _ => unreachable!(),
    }
    app
}

/// Draws the card, then takes the page's own events one by one: the frame
/// after each one is collab's answer to it.
fn record_events(path: &Path, app: &mut App, events: &[Value]) -> String {
    app.tern = true;
    app.surface.browser = true;
    app.paths.data = "demo/.collab".into();
    let terminal = peer();
    let input = terminal.0.clone();
    let mut session = session(path, terminal);
    let surface = session.open(SurfaceOptions::inline()).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    session.render(surface, app.view()).unwrap();
    for event in events {
        input.borrow_mut().input.push_back(format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(30))).unwrap() else { panic!("no route for {event}") };
        app.on_msg(msg);
        session.render(surface, app.view()).unwrap();
    }
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();
    normalized(path)
}

fn send_with_no_answer() -> Value {
    json!({"ev":"action", "sf":"s1", "id":"dock.question.body.options0", "act":"submit", "value":{}})
}

/// The Web page presses `Send answers` with no answer.
pub(super) fn record_error(path: &Path) -> String {
    record_events(path, &mut scene("long"), &[send_with_no_answer()])
}

#[test]
fn a_web_send_with_no_answer_is_refused_with_one_error_until_an_answer_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = scene("long");
    let id = app.questions[0].id;
    record_events(&dir.path().join("twice.jsonl"), &mut app, &[send_with_no_answer(), send_with_no_answer()]);
    let card = |app: &App| app.question_card().unwrap().to_json().to_string();
    assert_eq!(card(&app).matches("Answer each question before you send.").count(), 1);
    // the question stays open and has no answer
    assert_eq!(app.questions[0].id, id);
    assert!(app.hub.read(|store| store.pending_question(id)).unwrap().is_some());
    let change = json!({"ev":"change", "sf":"s1", "id":"dock.question.body.options0", "item":"0", "value":"0"});
    record_events(&dir.path().join("change.jsonl"), &mut app, &[change]);
    assert!(!card(&app).contains("Answer each question before you send."));
    // only the missing answer stopped it
    record_events(&dir.path().join("answered.jsonl"), &mut app, &[send_with_no_answer()]);
    assert!(app.questions.is_empty() && app.hub.read(|store| store.pending_question(id)).unwrap().is_none());
}

#[test]
fn web_question_card_uses_the_asking_avatar_and_keeps_editor_routes() {
    let mut app = scene("other");
    app.surface.browser = true;
    let view = app.view();
    let card = view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    assert_eq!(card.props()["role"], "collab.view.ask");
    let avatar = &card.child_nodes()[0];
    assert_eq!(avatar.kind(), "avatar");
    assert_eq!(avatar.props()["text"], "alice");
    let dock = card.to_json().to_string();
    assert!(!dock.contains("@alice asks"));
    assert!(dock.contains("Write the report next to the source file."));
    let foot = &card.child_nodes()[2];
    assert_eq!(foot.child_nodes()[0].props()["text"], "Cancel");
    assert_eq!(foot.child_nodes()[1].props()["keys"], json!(["enter"]));
    let doc = Doc::from_view(view).unwrap();
    let wire = serde_json::to_string(&Doc::new().ops(&doc, "s1")).unwrap();
    for id in ["dock.question.body.options0", "dock.question.body.other", "dock.question.foot.save", "dock.question.foot.cancel"] {
        assert!(wire.contains(id), "no node at {id}");
    }
}

#[test]
#[ignore = "export question frames outside the worktree"]
fn question_wire_frames() {
    let dir = Path::new(&std::env::var_os("COLLAB_QUESTION_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    for kind in ["single", "multi", "other", "second"] {
        let mut app = scene(kind);
        let _ = record(&dir.join(format!("tern-{kind}.jsonl")), &mut app);
        app.surface.browser = true;
        let _ = record_as(&dir.join(format!("web-{kind}.jsonl")), &mut app, SurfaceOptions::inline());
    }
}

fn frame_cost(kind: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = scene(kind);
    app.tern = true;
    app.surface.browser = true;
    let now = Instant::now();
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
}

#[test]
#[ignore = "measure the Web question frame on a quiet core"]
fn question_pick_frame_cost() {
    frame_cost("second");
}

#[test]
#[ignore = "measure the Web Other answer frame on a quiet core"]
fn question_other_frame_cost() {
    frame_cost("other");
}
