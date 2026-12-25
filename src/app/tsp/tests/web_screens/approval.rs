use super::*;
use tern_sdk::reconcile::Doc;

const NOTICE: &str = "@robin re://7 finch's plan #7 waits for your approval: Approve on it, Review to note its rows";
const BODY: &str = "Check the [saved batches](https://example.test/batches) before and after reconnect.";
const BAND: &str = "collab.view.plan.approval";

fn scene() -> (App, usize, usize) {
    let mut app = App::offline(&["finch", "moss"]);
    let prompt = "Verify the offline queue after reconnect.";
    let i = app.entry("robin", None, Kind::Mine, prompt.into(), prompt.into());
    app.entries[i].post = 6;
    app.entries[i].at = "09:05".into();
    let body = format!("@robin re #6 (\"{prompt}\"): {BODY}");
    let plan = app.entry("finch", None, Kind::Post { to_me: true }, format!("[plan] {body}"), body);
    app.entries[plan].post = 7;
    app.entries[plan].at = "09:06".into();
    let notice = app.entry("moss", None, Kind::Post { to_me: true }, format!("[review] {NOTICE}"), NOTICE.into());
    app.entries[notice].post = 8;
    app.entries[notice].at = "09:07".into();
    (app, plan, notice)
}

fn waiting(app: &mut App) {
    let about = crate::store::About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..Default::default() };
    assert!(app.plan_waits(NOTICE, &about).is_some());
}

pub(super) fn browser_scene(cols: u32, pending: bool, addressed: bool, inbox: bool) -> App {
    let (mut app, plan, notice) = scene();
    waiting(&mut app);
    if !addressed {
        app.entries[plan].kind = Kind::Post { to_me: false };
        app.entries[plan].text = format!("[plan] {BODY}");
        app.entries[plan].detail = BODY.into();
    }
    if !pending {
        app.read_plan_verdict(7);
    }
    app.surface.browser = true;
    app.surface.cols = cols;
    if inbox {
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(notice));
    } else {
        app.entries.truncate(notice);
    }
    app
}

pub(super) fn browser_multiple() -> App {
    let mut app = browser_scene(120, true, true, false);
    let body = "Check the second plan.";
    let second = app.entry("moss", None, Kind::Post { to_me: true }, format!("[plan] {body}"), body.into());
    app.entries[second].post = 9;
    let about = crate::store::About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..Default::default() };
    let notice = "@robin re://9 moss's plan #9 waits for your approval: Approve on it, Review to note its rows";
    assert_eq!(app.plan_waits(notice, &about), Some(second));
    app
}

#[test]
fn web_approval_flag_follows_the_plan_card() {
    let (mut app, plan, notice) = scene();
    app.tern = true;
    app.surface.browser = true;
    let card = |app: &App, i| app.transcript_node(i, false, false, false).to_json();
    let check = |app: &App, pending: bool| {
        for index in [plan, notice] {
            let message = card(app, index);
            assert_eq!(message["p"].get("approvalPending"), pending.then_some(&Value::Bool(true)), "{message}");
            let body = message.to_string();
            assert_eq!(body.contains(BAND), pending, "{message}");
            assert!(!body.contains(r#""allow":"Approve""#), "{message}");
        }
    };
    check(&app, false);
    waiting(&mut app);
    check(&app, true);
    assert_eq!(card(&app, plan)["p"]["replyQuote"], "Verify the offline queue after reconnect.");

    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(notice));
    let sheet = app.view().regions()[2].as_ref().unwrap().child_nodes()[0].to_json().to_string();
    assert_eq!(sheet.matches(BAND).count(), 2, "{sheet}");
    assert_eq!(sheet.matches(r#""approvalPending":true"#).count(), 2, "{sheet}");
    assert!(!sheet.contains(r#""allow":"Approve""#), "{sheet}");

    app.surface.browser = false;
    let tern = card(&app, plan);
    assert!(tern["p"].get("approvalPending").is_none() && tern.to_string().contains(r#""allow":"Approve""#));
    app.surface.browser = true;

    app.read_plan_verdict(7);
    check(&app, false);
    let (mut app, _, _) = scene();
    app.surface.browser = true;
    waiting(&mut app);
    app.show_closed_plan(7, crate::store::PlanStep::Cancelled);
    check(&app, false);
}

#[test]
#[ignore = "export the Tern approval frame outside the worktree"]
fn approval_tern_frame() {
    let dir = Path::new(&std::env::var_os("COLLAB_APPROVAL_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let (mut app, _, _) = scene();
    waiting(&mut app);
    let _ = record(&dir.join("approval-tern.jsonl"), &mut app);
}

#[test]
#[ignore = "measure the waiting Web plan frame on a quiet core"]
fn approval_web_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let (mut app, _, _) = scene();
    waiting(&mut app);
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
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

const REVIEW_PLAN: &str = "# Preview heading for the saved report\n\n**Scope:** only the preview changes. The saved report and export stay as they are.\n\n1. **Read the saved columns** (`src/report.ts`). The preview takes its heading from the same column list as the export.\n    - Read the [saved fixture](https://example.test/fixture).\n2. **Add the preview heading** (`src/preview.ts`). An empty report shows the heading and no rows.\n3. **Check the empty preview** (`tests/preview.test.ts`). Compare the output with the saved fixture.\n\n```sh\nnpm run check\ncargo nextest run preview\n```\n\n| Report | Result |\n| --- | --- |\n| Saved | Heading shown |\n\nAfter approval, add steps 1–3 to the board as separate tasks.";

pub(super) fn plan_panel_scene() -> App {
    let (mut app, plan, _) = scene();
    app.entries[plan].detail = REVIEW_PLAN.into();
    waiting(&mut app);
    app.open_plan(plan);
    app.tern = true;
    app
}

/// The Web's Plan with each answer: it waits, its reason is written, or
/// `Cancel plan…` was pressed.
pub(super) fn browser_plan(kind: &str) -> App {
    let mut app = plan_panel_scene();
    app.surface.browser = true;
    app.review.formal_plans.insert(7, true);
    app.review.cancellable_plans.insert(7);
    match kind {
        "waiting" => {}
        "back" => {
            app.plan_verdict(false);
            app.input.set("Keep the change in the preview only.".into());
        }
        "cancel" => app.plan_cancel_action(7, None),
        _ => unreachable!("{kind}"),
    }
    app
}

#[test]
fn web_plan_panel_labels_the_existing_note_and_shows_only_a_known_verdict() {
    let mut app = plan_panel_scene();
    let panel = |app: &App| app.plan_panel().unwrap().to_json();
    let tern = panel(&app).to_string();
    assert!(!tern.contains("reviewState") && !tern.contains("reviewTitle") && !tern.contains("collab.view.review.plan"));
    app.surface.browser = true;
    let web = panel(&app);
    assert_eq!(web["p"]["reviewTitle"], "Plan #7");
    assert_eq!(web["p"]["reviewState"], "yours");
    assert!(web.to_string().contains(r#""title":"Close  Esc""#));
    app.note_at(6);
    let web = panel(&app).to_string();
    assert!(web.contains(r#""reviewTarget":"Line 7""#) && web.contains(".lines.l6"));
    assert!(web.contains(r#""title":"Close""#) && !web.contains("Close  Esc"));
    app.drop_note();
    app.read_plan_verdict(7);
    assert!(panel(&app)["p"].get("reviewState").is_none());
    app.show_closed_plan(7, crate::store::PlanStep::Cancelled);
    assert_eq!(panel(&app)["p"]["reviewState"], "cancelled");
}

#[test]
#[ignore = "export identical Plan scenarios for Web and Tern comparisons"]
fn plan_panel_recordings() {
    let dir = Path::new(&std::env::var_os("COLLAB_PLAN_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let mut app = plan_panel_scene();
    let now = Instant::now();
    let save = |app: &mut App, scene: &str| {
        for (profile, cols, browser) in [("web", 168, true), ("tern", 168, false)] {
            app.surface.browser = browser;
            app.surface.cols = cols;
            let path = dir.join(format!("{scene}-{profile}.jsonl"));
            let format = if browser { SurfaceOptions::inline() } else { SurfaceOptions::screen() };
            let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_at(now) };
            record_view(&path, format, view);
        }
    };
    save(&mut app, "plan-waiting");
    app.note_at(2);
    app.input.set("Include the fixture with a missing date.".into());
    app.add_note();
    app.note_at(5);
    save(&mut app, "plan-note");
    app.drop_note();
    app.plan_verdict(false);
    app.input.set("Keep the change in the preview only.".into());
    save(&mut app, "plan-send-back");
    app.drop_note();
    app.read_plan_verdict(7);
    save(&mut app, "plan-notes-only");
    app.review.formal_plans.insert(7, true);
    app.review.cancellable_plans.insert(7);
    save(&mut app, "plan-can-cancel");
    app.plan_cancel_action(7, None);
    save(&mut app, "plan-confirm-cancel");
    app.plan_cancel_action(7, Some(false));
    app.show_closed_plan(7, crate::store::PlanStep::Cancelled);
    save(&mut app, "plan-closed");
}

#[test]
#[ignore = "measure the open Web Plan frame with tests/bench-compare.sh"]
fn plan_panel_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = plan_panel_scene();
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
