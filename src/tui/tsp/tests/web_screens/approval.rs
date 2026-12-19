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
