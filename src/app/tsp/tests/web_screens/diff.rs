use super::*;
use crate::app::tsp::review::in_review;
use tern_sdk::reconcile::Doc;

const TITLE: &str = "Show the preview heading without changing the saved report";
const PATCH: &str = concat!(
    "diff --git a/src/preview.ts b/src/preview.ts\n",
    "@@ -1,6 +1,6 @@ export function preview(report: Report) with more context for the review heading\n",
    " // Preview rows\n",
    "-  return rows.map(format);\n",
    "+  return rows.length ? rows.map(format) : [header(report, { keepColumns: true, fallback: 'Unknown', key: 'an_unbroken_export_preview_heading_that_still_wraps_at_the_edge_of_the_window' })];\n",
    " // Keep the saved data unchanged\n",
    " export const columns = report.columns;\n",
    " \n function header(report: Report, opts: HeaderOpts) {\n",
    "diff --git a/src/format.ts b/src/format.ts\n@@ -1 +1 @@\n-old\n+new\n",
    "diff --git a/tests/preview.test.ts b/tests/preview.test.ts\n@@ -1 +1 @@\n-before\n+after\n",
);

pub(super) fn scene() -> App {
    let mut app = App::try_offline(&["cedar", "finch"]).unwrap();
    app.submit(&format!("/task {TITLE}"));
    let mut answer = String::new();
    app.hub.write(|s| s.claim(1, "cedar", &mut answer)).unwrap();
    app.hub.write(|s| s.done(1, "cedar", Some("HEAD"), Some("finch"), &mut answer)).unwrap();
    app.reviews = in_review(&app.hub, &app.paths.root);
    let review = app.reviews.iter_mut().find(|r| r.id == 1).unwrap();
    review.summary = "3 files +3 −3".into();
    app.open_diff(1);
    app.diff.as_mut().unwrap().2 = split_diff(PATCH);
    app.note_on(3);
    app.input.set("Please keep the label when there is no date.".into());
    app.add_note();
    app
}

fn pr_scene() -> App {
    let mut app = App::offline(&["cedar", "finch"]);
    let root = &app.paths.root;
    let git = |args: &[&str]| crate::runtime::server::git(root, args).unwrap_or_else(|| panic!("git {args:?}"));
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["commit", "--no-gpg-sign", "-qm", "initial", "--allow-empty"]);
    git(&["switch", "-qc", "target"]);
    let commit = |file: &str, line: &str| {
        std::fs::write(root.join(file), line).unwrap();
        git(&["add", file]);
        git(&["commit", "--no-gpg-sign", "-qm", file]);
        git(&["rev-parse", "HEAD"])
    };
    let base = commit("previous.txt", "Already on the target.\n");
    let head = commit("preview.txt", "Show the preview heading.\n");
    git(&["switch", "-q", "main"]);
    commit("local.txt", "Only on local main.\n");
    let target = crate::store::PrDelivery { branch: "target".into(), base, head, stat: "1 file changed, 1 insertion(+)".into() };
    app.hub
        .write(|s| {
            let mut title = String::new();
            s.add_task(1, TITLE, "cedar", None, None)?;
            s.claim(1, "cedar", &mut title)?;
            let receipt = crate::store::ReceiptRows { sha: Some(&target.head), tree: None, rows: &[] };
            s.done_delivery(
                1,
                "cedar",
                None,
                Some("finch"),
                false,
                Some(&target.head),
                Some((None, &receipt)),
                Some(7),
                Some(&target),
                false,
                false,
                &mut title,
            )
        })
        .unwrap();
    app.reviews = in_review(&app.hub, root);
    app.open_diff(1);
    app
}

#[test]
fn a_pr_review_panel_reads_only_the_prs_files() {
    let mut app = pr_scene();
    assert_eq!(app.reviews[0].summary, "1 file +1 −0");
    for browser in [false, true] {
        app.surface.browser = browser;
        let panel = app.diff_panel().unwrap().to_json().to_string();
        assert!(panel.contains("preview.txt") && !panel.contains("previous.txt") && !panel.contains("local.txt"), "{panel}");
    }
}

#[test]
fn web_task_diff_uses_the_open_review_and_marks_its_noted_file() {
    let mut app = scene();
    app.note_on(5);
    let panel = |app: &App| app.diff_panel().unwrap().to_json();
    let tern = panel(&app).to_string();
    assert!(!tern.contains("reviewSubject") && !tern.contains("reviewTarget") && !tern.contains("collab.view.review.task"));
    assert_eq!(tern.matches(r#""icon":"pen""#).count(), 1, "only the note has a pen");
    app.surface.browser = true;
    let web = panel(&app);
    assert_eq!(web["p"]["actor"]["text"], "cedar");
    assert_eq!(web["p"]["reviewSubject"], TITLE);
    assert_eq!(web["p"]["reviewer"], "finch");
    assert_eq!(web["p"]["reviewState"], "review");
    let web = web.to_string();
    assert_eq!(web.matches(r#""icon":"pen""#).count(), 2, "the file and its note have a pen");
    assert!(web.contains(r#""reviewTarget":"src/preview.ts:4""#) && web.contains(".lines.l5"));
    assert!(web.contains(r#""title":"Close""#) && !web.contains("Close  Esc"));
    app.reviews[0].reviewer = Some(app.opts.human.clone());
    assert_eq!(panel(&app)["p"]["reviewState"], "yours");
    app.reviews.clear();
    assert!(panel(&app)["p"].get("reviewState").is_none());
    app.drop_note();
    assert!(panel(&app).to_string().contains(r#""title":"Close  Esc""#));
    app.diff.as_mut().unwrap().0 = None;
    let commit = panel(&app).to_string();
    assert!(!commit.contains("reviewTitle") && !commit.contains("Approve") && commit.contains(r#""k":"diff""#));
}

pub(super) fn branch_scene() -> App {
    let mut app = App::offline(&["cedar", "finch"]);
    app.tern = true;
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = "c:ab12cd34".into();
    app.log = Some((
        vec![crate::app::Commit {
            full: "ab12cd34aabbccddeeff00112233445566778899".into(),
            short: "ab12cd34".into(),
            who: "cedar".into(),
            when: String::new(),
            subject: TITLE.into(),
        }],
        Default::default(),
        "main".into(),
    ));
    app.diff = Some((None, app.branch_pick.clone(), split_diff(PATCH), 0));
    app
}

#[test]
fn web_branch_path_roles_leave_the_diff_rows_and_tern_names_unchanged() {
    fn file_rows(view: &Value) -> Vec<Value> {
        if view["p"]["key"] == "content" {
            return view["c"].as_array().unwrap().iter().filter(|row| row["c"][1]["k"] == "diff").cloned().collect();
        }
        view["c"].as_array().into_iter().flatten().flat_map(file_rows).collect()
    }
    let mut app = branch_scene();
    let tern = file_rows(&app.branch_picker().to_json());
    app.surface.browser = true;
    let mut web = file_rows(&app.branch_picker().to_json());
    assert_eq!(web.len(), 3);
    for file in &mut web {
        assert_eq!(file["c"][0]["p"].as_object_mut().unwrap().remove("role"), Some(json!("collab.view.review.path")));
    }
    assert_eq!(web, tern);
}

#[test]
#[ignore = "export the matching task Diff and Branch screens for Web and Tern"]
fn task_diff_recordings() {
    let dir = Path::new(&std::env::var_os("COLLAB_DIFF_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let mut app = scene();
    let now = Instant::now();
    let save = |app: &mut App, name: &str| {
        for (profile, cols, browser) in [("wide", 168, true), ("narrow", 46, true), ("tern", 168, false)] {
            app.surface.browser = browser;
            app.surface.cols = cols;
            let path = dir.join(format!("diff-{name}-{profile}.jsonl"));
            let format = if browser { SurfaceOptions::inline() } else { SurfaceOptions::screen() };
            let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_at(now) };
            record_view(&path, format, view);
        }
    };
    save(&mut app, "task-note");
    app.reviews[0].reviewer = Some(app.opts.human.clone());
    app.note_on(5);
    save(&mut app, "task-editor");
    app.drop_note();
    app.notes.clear();
    app.reviews[0].summary.clear();
    app.diff.as_mut().unwrap().2.clear();
    save(&mut app, "task-empty");
    save(&mut pr_scene(), "pr-target");
    save(&mut branch_scene(), "branch");
}

#[test]
#[ignore = "measure the open Web task Diff frame with tests/bench-compare.sh"]
fn task_diff_frame_cost() {
    diff_frame_cost(scene());
}

#[test]
#[ignore = "measure the open Web Branch frame with tests/bench-compare.sh"]
fn branch_diff_frame_cost() {
    diff_frame_cost(branch_scene());
}

fn diff_frame_cost(mut app: App) {
    use std::sync::atomic::Ordering::Relaxed;

    app.surface.browser = true;
    app.surface.cols = 168;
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
