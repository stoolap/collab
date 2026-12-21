use super::*;
use serde_json::{Value, json};

const REPLY: &str = "Moved lines 120-180 of src/a.rs to src/b.rs, now lines 40-100.";

/// A store on disk in `data`, synced as collab's server opens it, and its
/// database, for a second session on it.
fn store(data: &Path) -> (stoolap::Database, Session) {
    let db = stoolap::Database::open(&format!("file://{}?sync=full", data.join("db").display())).unwrap();
    crate::store::init_schema(&db).unwrap();
    (db.clone(), Session::new(db).unwrap())
}

/// An old record file of member `name` with `kept` ended calls.
fn old_file(data: &Path, name: &str, kept: usize) -> PathBuf {
    let file = old_calls_file(data, name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut text = String::new();
    for n in 0..kept {
        text.push_str(&format!("{{\"call\":\"toolu_01Old{n:020}\",\"reply\":null}}\n"));
        text.push_str(&format!("{{\"call\":\"toolu_01Old{n:020}\",\"reply\":{{\"Ok\":\"{REPLY}\"}}}}\n"));
    }
    fs::write(&file, text).unwrap();
    file
}

/// What the record of one call costs with KEPT earlier calls kept: the
/// look-up, the start and the reply, each synced; the plan of the look-up,
/// and the one import of an old file of KEPT calls.
#[test]
#[ignore]
fn record_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let kept: usize = std::env::var("KEPT").ok().and_then(|n| n.parse().ok()).unwrap_or(1000);
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (db, store) = store(data);
    old_file(data, "kim", kept);
    let start = std::time::Instant::now();
    State::default().import_old_calls(&store, data, "kim", &AtomicBool::new(false)).unwrap();
    let import = start.elapsed();
    let mut plan = String::new();
    let mut rows =
        db.query("EXPLAIN SELECT status, result, pgid, started, is_error FROM calls WHERE session = $1 AND call = $2", ("move:kim", "toolu_01New")).unwrap();
    while rows.advance() {
        plan.push_str(rows.current_row().get(0).and_then(stoolap::Value::as_str).unwrap_or_default());
        plan.push('\n');
    }
    let runs: u32 = 20;
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for n in 0..runs {
        let call = format!("toolu_01New{n:020}");
        assert_eq!(recorded(&store, "kim", &call).unwrap(), None);
        store.call_started(&session("kim"), &call, TOOL).unwrap();
        assert!(store.call_done(&session("kim"), &call, REPLY, false).unwrap());
    }
    let took = start.elapsed() / runs;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(runs), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(runs));
    println!("record: {kept} calls kept, {allocs} allocations, {bytes} bytes, {took:?} per call; import {import:?}\n{plan}");
}

struct Tree {
    _temp: tempfile::TempDir,
    root: PathBuf,
    marker: PathBuf,
}

impl Tree {
    fn new(src: &[u8], dst: Option<&[u8]>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("worktree");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("src"), src).unwrap();
        if let Some(dst) = dst {
            fs::write(root.join("dst"), dst).unwrap();
        }
        let marker = temp.path().join("pending");
        Self { _temp: temp, root, marker }
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        fs::read(self.root.join(path)).unwrap()
    }

    fn run(&self, m: &Move) -> io::Result<String> {
        run(&self.root, &self.marker, m, &AtomicBool::new(false))
    }
}

fn move_to(first: usize, last: usize, a: &str, b: &str, at: Value) -> Move {
    serde_json::from_value(json!({"source":"src", "target":"dst", "first":first, "last":last, "first_text":a, "last_text":b, "at":at})).unwrap()
}

#[test]
fn a_large_block_moves_byte_for_byte_and_git_marks_the_lines_as_moved() {
    use std::process::Command;

    let block: String = (1..=2000).map(|n| format!("line {n:04} in the original block\n")).collect();
    let t = Tree::new(format!("keep this\n{block}tail\n").as_bytes(), Some(b"target\n"));
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(&t.root).output().unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "--", "src", "dst"]);
    let m = move_to(2, 2001, "line 0001 in the original block", "line 2000 in the original block", json!("end"));
    assert_eq!(t.run(&m).unwrap(), "Moved 2000 lines from src to dst:2–2001.");
    assert_eq!(t.bytes("src"), b"keep this\ntail\n");
    assert_eq!(t.bytes("dst"), format!("target\n{block}").as_bytes());
    let diff = git(&["-c", "color.diff.oldMoved=magenta", "-c", "color.diff.newMoved=cyan", "diff", "--color=always", "--color-moved=zebra"]);
    // Git can put a separate color span on the leading +/- column.
    assert_eq!(diff.lines().filter(|s| s.contains("\x1b[35m") && s.contains("line ")).count(), 2000, "{:.400?}", diff);
    assert_eq!(diff.lines().filter(|s| s.contains("\x1b[36m") && s.contains("line ")).count(), 2000, "{:.400?}", diff);
}

#[test]
fn stale_guards_and_nonexistent_anchor_leave_files_unchanged() {
    let t = Tree::new(b"base\r\nsource\r\n", Some(b"target\r\n"));
    let m = move_to(2, 2, "stale", "source", json!("end"));
    assert!(t.run(&m).unwrap_err().to_string().contains("src:2 has \"source\""));
    let m = move_to(2, 2, "source", "source", json!({"after":{"line":1,"text":"stale"}}));
    assert!(t.run(&m).unwrap_err().to_string().contains("dst:1 has \"target\""));
    fs::remove_file(t.root.join("dst")).unwrap();
    assert!(t.run(&m).is_err());
    assert!(!t.root.join("dst").exists());
    assert_eq!(t.bytes("src"), b"base\r\nsource\r\n");
}

#[test]
fn crlf_and_no_final_newline_move_without_rewriting_bytes() {
    let t = Tree::new(b"first\r\nsecond\r\nlast", Some(b"target\r\nrest"));
    let m = move_to(3, 3, "last", "last", json!({"after":{"line":1,"text":"target"}}));
    assert!(t.run(&m).unwrap_err().to_string().contains("separator"));
    let m = move_to(2, 2, "second", "second", json!({"after":{"line":1,"text":"target"}}));
    t.run(&m).unwrap();
    assert_eq!(t.bytes("dst"), b"target\r\nsecond\r\nrest");
    fs::remove_file(t.root.join("dst")).unwrap();
    let m = move_to(2, 2, "last", "last", json!("end"));
    t.run(&m).unwrap();
    assert_eq!(t.bytes("src"), b"first\r\n");
    assert_eq!(t.bytes("dst"), b"last");
}

#[test]
fn whole_file_moves_to_a_new_path_are_refused_but_merges_keep_an_empty_source() {
    let t = Tree::new(b"line\n", None);
    let m = move_to(1, 1, "line", "line", json!("end"));
    assert!(t.run(&m).unwrap_err().to_string().contains("use git mv or Move to"));
    fs::write(t.root.join("dst"), b"existing\n").unwrap();
    t.run(&m).unwrap();
    assert_eq!(t.bytes("src"), b"");
    assert_eq!(t.bytes("dst"), b"existing\nline\n");
}

#[test]
fn a_single_file_moves_once_and_rejects_overlap() {
    let t = Tree::new(b"a\nb\nc\nd\n", None);
    let mut m = move_to(1, 2, "a", "b", json!({"after":{"line":1,"text":"a"}}));
    m.target = "src".into();
    assert!(t.run(&m).unwrap_err().to_string().contains("overlaps"));
    m.at = At::End;
    assert_eq!(t.run(&m).unwrap(), "Moved 2 lines from src to src:3–4.");
    assert_eq!(t.bytes("src"), b"c\nd\na\nb\n");
    assert!(!t.marker.exists());
}

#[test]
fn paths_cannot_leave_the_worktree_or_enter_a_link() {
    let t = Tree::new(b"first\nsecond\n", Some(b"target\n"));
    let outside = t.root.parent().unwrap().join("outside");
    fs::write(&outside, b"outside\n").unwrap();
    let mut m = move_to(2, 2, "second", "second", json!("end"));
    for path in [PathBuf::from("../outside"), outside.clone(), t.root.clone()] {
        m.target = path;
        assert!(t.run(&m).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, t.root.join("link")).unwrap();
        m.target = "link".into();
        assert!(t.run(&m).is_err());
        std::os::unix::fs::symlink(t.root.parent().unwrap(), t.root.join("parent")).unwrap();
        m.target = "parent/outside".into();
        assert!(t.run(&m).is_err());
        fs::hard_link(t.root.join("src"), t.root.join("alias")).unwrap();
        m.target = "alias".into();
        assert!(t.run(&m).unwrap_err().to_string().contains("same file"));
    }
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
    assert_eq!(fs::read(outside).unwrap(), b"outside\n");
}

#[cfg(not(unix))]
#[test]
fn a_target_under_missing_directories_is_refused_off_unix() {
    let t = Tree::new(b"first\nsecond\n", None);
    let mut m = move_to(2, 2, "second", "second", json!("end"));
    m.target = "a/b/dst".into();
    assert!(t.run(&m).unwrap_err().to_string().contains("Make the directory"));
    assert!(!t.root.join("a").exists());
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
}

#[cfg(unix)]
#[test]
fn a_target_under_missing_directories_makes_them_in_the_worktree() {
    let t = Tree::new(b"first\nsecond\n", None);
    let mut m = move_to(2, 2, "second", "second", json!("end"));
    m.target = "a/b/dst".into();
    assert_eq!(t.run(&m).unwrap(), "Moved 1 lines from src to a/b/dst:1–1.");
    assert_eq!(t.bytes("src"), b"first\n");
    assert_eq!(t.bytes("a/b/dst"), b"second\n");
    assert!(!t.marker.exists());
}

#[cfg(unix)]
#[test]
fn a_failed_sync_of_a_new_directory_removes_it() {
    let t = Tree::new(b"first\nsecond\n", None);
    fs::create_dir(t.root.join("a")).unwrap();
    let Err(e) = make_parents(&t.root, Path::new("a/b/c/dst"), |_| Err(io::Error::other("no sync"))) else { panic!("the sync failed") };
    assert_eq!(e.to_string(), "no sync");
    assert!(t.root.join("a").is_dir(), "a directory the move did not make stays");
    assert!(!t.root.join("a/b").exists());
    let made = make_parents(&t.root, Path::new("a/b/c/dst"), File::sync_all).unwrap();
    assert!(t.root.join("a/b/c").is_dir());
    drop(made);
    assert!(!t.root.join("a/b").exists());
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
}

#[cfg(unix)]
#[test]
fn a_failed_move_leaves_no_new_directory_and_links_stay_refused() {
    let t = Tree::new(b"first\nsecond\n", None);
    let mut m = move_to(2, 2, "second", "second", json!("end"));
    m.target = "a/b/dst".into();
    let stop = AtomicBool::new(false);
    assert!(move_on(&t.root, &t.marker, &m, &stop, |_| stop.store(true, Ordering::Relaxed)).is_err());
    assert!(!t.root.join("a").exists());
    fs::create_dir(t.root.join("a")).unwrap();
    stop.store(false, Ordering::Relaxed);
    let e = move_on(&t.root, &t.marker, &m, &stop, |_| fs::write(t.root.join("src"), b"edited\n").unwrap()).unwrap_err();
    assert!(e.to_string().contains("src changed"));
    assert!(t.root.join("a").is_dir(), "a directory the move did not make stays");
    assert!(!t.root.join("a/b").exists());
    fs::write(t.root.join("src"), b"first\nsecond\n").unwrap();
    m.target = "src/b/dst".into();
    assert!(t.run(&m).unwrap_err().to_string().contains("Not a regular worktree path"));
    #[cfg(unix)]
    {
        let outside = t.root.parent().unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, t.root.join("link")).unwrap();
        m.target = "link/new/dst".into();
        assert!(t.run(&m).unwrap_err().to_string().contains("Not a regular worktree path"));
        assert!(!outside.join("new").exists());
    }
    #[cfg(unix)]
    {
        // A missing directory turns into a link after check_path.
        let outside = t.root.parent().unwrap().join("outside");
        m.target = "b/c/dst".into();
        let e = move_on(&t.root, &t.marker, &m, &stop, |p| {
            if matches!(p, Point::Checked) {
                std::os::unix::fs::symlink(&outside, t.root.join("b")).unwrap();
            }
        })
        .unwrap_err();
        assert!(e.to_string().contains("Not a regular worktree path"), "{e}");
        assert!(!outside.join("c").exists());
        // A made directory moved away and a link put in its place: the
        // cleanup goes through the made directory, never the link.
        fs::create_dir(outside.join("c")).unwrap();
        m.target = "d/c/dst".into();
        let e = move_on(&t.root, &t.marker, &m, &stop, |p| {
            if matches!(p, Point::Staged) {
                fs::rename(t.root.join("d"), t.root.join("away")).unwrap();
                std::os::unix::fs::symlink(&outside, t.root.join("d")).unwrap();
                stop.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
        assert!(e.to_string().contains("stopped"), "{e}");
        assert!(outside.join("c").is_dir());
        stop.store(false, Ordering::Relaxed);
    }
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
    assert!(!t.marker.exists());
    m.target = "../escape/dst".into();
    assert!(t.run(&m).is_err());
    assert!(!t.root.parent().unwrap().join("escape").exists());
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
}

#[test]
fn cancel_before_or_during_preparation_and_do_not_overwrite_an_external_edit() {
    let t = Tree::new(b"first\nsecond\n", Some(b"target\n"));
    let m = move_to(2, 2, "second", "second", json!("end"));
    let stop = AtomicBool::new(true);
    assert!(run(&t.root, &t.marker, &m, &stop).is_err());
    stop.store(false, Ordering::Relaxed);
    assert!(move_on(&t.root, &t.marker, &m, &stop, |_| stop.store(true, Ordering::Relaxed)).is_err());
    stop.store(false, Ordering::Relaxed);
    let e = move_on(&t.root, &t.marker, &m, &stop, |_| fs::write(t.root.join("src"), b"edited\n").unwrap()).unwrap_err();
    assert!(e.to_string().contains("src changed"));
    assert_eq!(t.bytes("src"), b"edited\n");
    assert_eq!(t.bytes("dst"), b"target\n");
    assert!(!t.marker.exists());
}

#[test]
fn a_marker_write_failure_does_not_touch_the_files() {
    let t = Tree::new(b"first\nsecond\n", Some(b"target\n"));
    let marker = t.marker.join("no-parent");
    let m = move_to(2, 2, "second", "second", json!("end"));
    assert!(run(&t.root, &marker, &m, &AtomicBool::new(false)).is_err());
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
    assert_eq!(t.bytes("dst"), b"target\n");
}

fn record_cut(t: &Tree) -> Vec<u8> {
    let record = serde_json::to_vec(&Pending {
        source: "src".into(),
        target: "dst".into(),
        cut: 6..13,
        source_before: hash(b"first\nsecond\n"),
        source_after: hash(b"first\n"),
        target_before: Some(hash(b"target\n")),
        target_after: hash(b"target\nsecond\n"),
    })
    .unwrap();
    fs::write(&t.marker, &record).unwrap();
    record
}

#[test]
fn recovery_discards_the_record_if_both_files_still_have_the_old_bytes() {
    let t = Tree::new(b"first\nsecond\n", Some(b"target\n"));
    record_cut(&t);
    recover(&t.root, &t.marker).unwrap();
    assert!(!t.marker.exists());
    assert_eq!(t.bytes("src"), b"first\nsecond\n");
    assert_eq!(t.bytes("dst"), b"target\n");
}

#[test]
fn recovery_keeps_the_record_if_the_source_was_cut_but_the_target_is_old() {
    let t = Tree::new(b"first\n", Some(b"target\n"));
    let record = record_cut(&t);
    let error = recover(&t.root, &t.marker).unwrap_err().to_string();
    assert!(error.contains("src changed and dst has its old contents"), "{error}");
    assert_eq!(fs::read(&t.marker).unwrap(), record);
    assert_eq!(t.bytes("src"), b"first\n");
    assert_eq!(t.bytes("dst"), b"target\n");
}

#[test]
#[ignore = "Run in a child process with a temporary worktree"]
fn crash_after_target() {
    let root = PathBuf::from(std::env::var_os("MOVE_LINES_TEST_TREE").unwrap());
    let marker = root.parent().unwrap().join("pending");
    let m = move_to(2, 2, "second", "second", json!("end"));
    let _ = move_on(&root, &marker, &m, &AtomicBool::new(false), |point| {
        if matches!(point, Point::TargetInstalled) {
            std::process::exit(86);
        }
    });
    panic!("The move did not reach the crash point");
}

#[test]
fn an_interrupted_move_recovers_once_and_preserves_a_conflicting_edit() {
    for edit in [false, true] {
        let t = Tree::new(b"first\nsecond\n", Some(b"target\n"));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "runtime::move_lines::tests::crash_after_target", "--ignored"])
            .env("MOVE_LINES_TEST_TREE", &t.root)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(86), "{out:?}");
        assert_eq!(t.bytes("src"), b"first\nsecond\n");
        assert_eq!(t.bytes("dst"), b"target\nsecond\n");
        if edit {
            fs::write(t.root.join("src"), b"edited\n").unwrap();
            assert!(recover(&t.root, &t.marker).unwrap_err().to_string().contains("src changed"));
            assert_eq!(t.bytes("src"), b"edited\n");
            assert!(t.marker.exists());
        } else {
            recover(&t.root, &t.marker).unwrap();
            recover(&t.root, &t.marker).unwrap();
            assert_eq!(t.bytes("src"), b"first\n");
            assert!(!t.marker.exists());
        }
        assert_eq!(t.bytes("dst"), b"target\nsecond\n");
    }
}

/// Member `name`'s worktree in `data` with `a.rs` and `b.rs`, the guard
/// line there twice so a second move would match it, and the move args.
fn twice(data: &Path, name: &str) -> (PathBuf, Value) {
    let tree = data.join("worktrees").join(name);
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
    fs::write(tree.join("b.rs"), "zero\n").unwrap();
    (tree, json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"}))
}

fn files(tree: &Path) -> (String, String) {
    (fs::read_to_string(tree.join("a.rs")).unwrap(), fs::read_to_string(tree.join("b.rs")).unwrap())
}

/// Member `name`'s call `call` allowed with `args` and run: its reply or
/// its refusal.
fn allowed_run(store: &Session, data: &Path, name: &str, call: &str, args: &Value) -> Result<String, String> {
    let request = format!("rq_{name}_{call}");
    let state = State::default();
    state.asked(name, &request, call, Some("auto"));
    state.answered(name, &request, Some(args));
    state.call_allowed(store, data, name, call, args, &args.to_string())
}

const UNMOVED: (&str, &str) = ("one\ntwo\ntwo\n", "zero\n");
const MOVED: (&str, &str) = ("one\ntwo\n", "zero\ntwo\n");

#[test]
fn projects_with_the_same_move_ids_do_not_share_approvals_or_edit_locks() {
    use crate::runtime::hub::Hub;

    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (tree_a, args) = twice(a.path(), "ann");
    let (tree_b, _) = twice(b.path(), "ann");
    let (other_a, _) = twice(a.path(), "bob");
    let (_, store_a) = store(a.path());
    let (db_b, store_b) = store(b.path());
    let a = (a, Hub::new(store_a).unwrap());
    let b = (b, Hub::new(Session::new(db_b).unwrap()).unwrap());
    let (left, right) = (&a.1.moves, &b.1.moves);

    left.asked("ann", "rq", "same", Some("plan"));
    right.asked("ann", "rq", "same", Some("auto"));
    assert_eq!(left.hook_mode("ann", "rq").as_deref(), Some("plan"));
    assert_eq!(right.hook_mode("ann", "rq").as_deref(), Some("auto"));
    assert_eq!(left.answered("ann", "rq", Some(&args)).as_deref(), Some("same"));
    assert_eq!(right.answered("ann", "rq", Some(&args)).as_deref(), Some("same"));
    left.revoke("ann");
    assert!(!left.allowed("ann", "same"));
    assert!(right.allowed("ann", "same"));

    let lock = left.edit_lock(&tree_a).unwrap();
    let held = lock.lock().unwrap();
    assert!(Arc::ptr_eq(&lock, &left.edit_lock(&tree_a.join("../ann")).unwrap()));
    assert!(left.edit_lock(&other_a).unwrap().try_lock().is_ok());
    assert!(right.edit_lock(&tree_b).unwrap().try_lock().is_ok());
    assert!(left.edit(&tree_a, &AtomicBool::new(true), || panic!("a stopped edit ran")).is_err());
    assert!(right.call_allowed(&store_b, b.0.path(), "ann", "same", &args, &args.to_string()).is_ok());
    assert_eq!(files(&tree_b), (MOVED.0.into(), MOVED.1.into()));
    assert_eq!(files(&tree_a), (UNMOVED.0.into(), UNMOVED.1.into()));
    drop(held);
}

#[test]
fn an_old_call_is_never_forgotten() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (tree, args) = twice(data, "kim");
    let (_, store) = store(data);
    let s = session("kim");
    // a call collab stopped in, one whose reply reached no one, then many more
    store.call_started(&s, "toolu_stopped", TOOL).unwrap();
    store.call_started(&s, "toolu_lost", TOOL).unwrap();
    store.call_done(&s, "toolu_lost", REPLY, false).unwrap();
    store.exec("BEGIN").unwrap();
    for n in 0..1000 {
        store.call_started(&s, &format!("toolu_{n}"), TOOL).unwrap();
        store.call_done(&s, &format!("toolu_{n}"), REPLY, false).unwrap();
    }
    store.exec("COMMIT").unwrap();
    let said = allowed_run(&store, data, "kim", "toolu_stopped", &args).unwrap_err();
    assert!(said.contains("its effect is not known"), "{said}");
    let said = allowed_run(&store, data, "kim", "toolu_lost", &args).unwrap();
    assert_eq!(said, format!("This call ran already: {REPLY}"));
    assert_eq!(files(&tree), (UNMOVED.0.into(), UNMOVED.1.into()));
    // another member's call of the same id is its own
    let (other, _) = twice(data, "lea");
    allowed_run(&store, data, "lea", "toolu_stopped", &args).unwrap();
    assert_eq!(files(&other), (MOVED.0.into(), MOVED.1.into()));
}

#[test]
fn an_old_record_file_goes_to_the_table_once() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (tree, args) = twice(data, "kim");
    let (_, store) = store(data);
    let s = session("kim");
    let old = "{\"call\":\"toolu_old\",\"reply\":null}\n\
               {\"call\":\"toolu_done\",\"reply\":null}\n\
               {\"call\":\"toolu_done\",\"reply\":{\"Ok\":\"moved\"}}\n\
               {\"call\":\"toolu_failed\",\"reply\":null}\n\
               {\"call\":\"toolu_failed\",\"reply\":{\"Err\":\"stale guard\"}}\n\
               {\"call\":\"toolu_cut\",\"rep";
    let file = old_calls_file(data, "kim");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // a crash cut its last line inside a character (ş is C5 9F)
    fs::write(&file, [old.as_bytes(), b"ly\":{\"Ok\":\"\xC5"].concat()).unwrap();
    // a stop ends the wait for another import and the reading of the
    // file; each keeps nothing, the file stays
    let stop = AtomicBool::new(true);
    let state = State::default();
    let other = state.importing.lock().unwrap();
    let said = state.import_old_calls(&store, data, "kim", &stop).unwrap_err();
    assert!(said.to_string().contains("stopped"), "{said}");
    drop(other);
    let said = state.import_old_calls(&store, data, "kim", &stop).unwrap_err();
    assert!(said.to_string().contains("stopped"), "{said}");
    // a stop after the transaction wrote its first row rolls that row back
    let some = [("toolu_failed".to_owned(), Some(("stale guard".to_owned(), true))), ("toolu_old".to_owned(), None)];
    let asked = std::cell::Cell::new(0);
    let said = store
        .calls_import(&s, TOOL, &some, || {
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                assert!(recorded(&store, "kim", "toolu_failed").unwrap().is_some(), "the first row is written");
            }
            asked.get() == 2
        })
        .unwrap_err();
    assert!(said.to_string().contains("stopped the import"), "{said}");
    assert!(file.exists());
    assert_eq!(recorded(&store, "kim", "toolu_failed").unwrap(), None);
    // an import cut after its start of toolu_done
    store.call_started(&s, "toolu_old", TOOL).unwrap();
    store.call_started(&s, "toolu_done", TOOL).unwrap();
    // the next call imports the rest, then moves
    allowed_run(&store, data, "kim", "toolu_new", &args).unwrap();
    assert!(!file.exists());
    assert_eq!(files(&tree), (MOVED.0.into(), MOVED.1.into()));
    let kept = |call: &str| recorded(&store, "kim", call).unwrap();
    assert_eq!(kept("toolu_old"), Some(None));
    assert_eq!(kept("toolu_done"), Some(Some(Ok("moved".into()))));
    assert_eq!(kept("toolu_failed"), Some(Some(Err("stale guard".into()))));
    assert_eq!(kept("toolu_cut"), None);
    // an import cut after its rows and before the file went: done again,
    // it changes no row
    fs::write(&file, old).unwrap();
    let said = allowed_run(&store, data, "kim", "toolu_old", &args).unwrap_err();
    assert!(said.contains("its effect is not known"), "{said}");
    assert!(!file.exists());
    assert_eq!(kept("toolu_done"), Some(Some(Ok("moved".into()))));
    assert!(kept("toolu_new").is_some_and(|r| r.is_some_and(|r| r.is_ok())));
    assert_eq!(files(&tree), (MOVED.0.into(), MOVED.1.into()));
}

#[test]
fn a_damaged_old_file_or_a_start_not_kept_moves_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (tree, args) = twice(data, "kim");
    let (_, store) = store(data);
    // a whole line that does not read, or an empty one inside: refused,
    // nothing of the file kept, the file stays
    let file = old_calls_file(data, "kim");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    for old in ["not json\n", "{\"call\":\"toolu_a\",\"reply\":null}\n\n{\"call\":\"toolu_b\",\"reply\":null}\n"] {
        fs::write(&file, old).unwrap();
        let said = allowed_run(&store, data, "kim", "toolu_bad", &args).unwrap_err();
        assert!(said.contains("damaged line") && said.contains("No file changed"), "{said}");
        assert!(file.exists());
        assert_eq!(recorded(&store, "kim", "toolu_a").unwrap(), None);
    }
    fs::remove_file(&file).unwrap();
    // its start cannot be written: refused before any byte changes
    store.exec("ALTER TABLE calls RENAME COLUMN tool TO kind").unwrap();
    let said = allowed_run(&store, data, "kim", "toolu_unkept", &args).unwrap_err();
    assert!(said.contains("cannot keep a record of this call") && said.contains("No file changed"), "{said}");
    assert_eq!(files(&tree), (UNMOVED.0.into(), UNMOVED.1.into()));
}

#[test]
fn a_stop_while_a_call_waits_to_edit_moves_nothing_and_is_kept() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (tree, args) = twice(data, "lea");
    let (db, store) = store(data);
    let watch = Session::new(db).unwrap();
    let state = State::default();
    state.asked("lea", "rq_wait", "toolu_wait", Some("auto"));
    state.answered("lea", "rq_wait", Some(&args));
    // another edit holds the lock
    let lock = state.edit_lock(&tree).unwrap();
    let editing = lock.lock().unwrap();
    let said = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (store, args, state) = (&store, &args, &state);
        s.spawn(move || tx.send(state.call_allowed(store, data, "lea", "toolu_wait", args, &args.to_string())).unwrap());
        let start = std::time::Instant::now();
        while recorded(&watch, "lea", "toolu_wait").unwrap() != Some(None) {
            assert!(start.elapsed() < Duration::from_secs(1), "no start kept");
            std::thread::sleep(Duration::from_millis(1));
        }
        state.revoke("lea");
        rx.recv_timeout(Duration::from_secs(1)).expect("the stop did not end the wait")
    });
    drop(editing);
    let said = said.unwrap_err();
    assert!(said.contains("stopped the move"), "{said}");
    assert_eq!(files(&tree), (UNMOVED.0.into(), UNMOVED.1.into()));
    // kept as it ended: the same call again says so and moves nothing
    let said = allowed_run(&store, data, "lea", "toolu_wait", &args).unwrap_err();
    assert!(said.contains("ran already") && said.contains("stopped the move"), "{said}");
    assert_eq!(files(&tree), (UNMOVED.0.into(), UNMOVED.1.into()));
}

#[test]
fn a_reply_not_kept_says_so_and_the_call_never_moves_again() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let (tree, args) = twice(data, "mia");
    let (db, store) = store(data);
    let watch = Session::new(db).unwrap();
    let state = State::default();
    state.asked("mia", "rq_reply", "toolu_reply", Some("auto"));
    state.answered("mia", "rq_reply", Some(&args));
    let lock = state.edit_lock(&tree).unwrap();
    let editing = lock.lock().unwrap();
    let said = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        let (store, args, state) = (&store, &args, &state);
        s.spawn(move || tx.send(state.call_allowed(store, data, "mia", "toolu_reply", args, &args.to_string())).unwrap());
        let start = std::time::Instant::now();
        while recorded(&watch, "mia", "toolu_reply").unwrap() != Some(None) {
            assert!(start.elapsed() < Duration::from_secs(1), "no start kept");
            std::thread::sleep(Duration::from_millis(1));
        }
        // the reply cannot be written once the call moved
        watch.exec("ALTER TABLE calls RENAME TO calls_kept").unwrap();
        drop(editing);
        rx.recv_timeout(Duration::from_secs(5)).expect("no reply")
    });
    watch.exec("ALTER TABLE calls_kept RENAME TO calls").unwrap();
    let said = said.unwrap();
    assert!(said.contains("did not keep this reply") && said.contains("does not move"), "{said}");
    assert_eq!(files(&tree), (MOVED.0.into(), MOVED.1.into()));
    // the same call again: its effect is not known, no second move
    let said = allowed_run(&store, data, "mia", "toolu_reply", &args).unwrap_err();
    assert!(said.contains("its effect is not known"), "{said}");
    assert_eq!(files(&tree), (MOVED.0.into(), MOVED.1.into()));
}
