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
        _ => unreachable!(),
    }
    app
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
    assert_eq!(foot.child_nodes()[0].props()["text"], "Cancel edit");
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
