use super::*;
use serde_json::{Value, json};

/// What the record of one call costs with KEPT earlier calls on file: the
/// look-up, the start and the reply, each synced.
#[test]
#[ignore]
fn record_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let kept: usize = std::env::var("KEPT").ok().and_then(|n| n.parse().ok()).unwrap_or(1000);
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let file = calls_file(data, "kim");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut text = String::new();
    for n in 0..kept {
        text.push_str(&format!("{{\"call\":\"toolu_01Old{n:020}\",\"reply\":null}}\n"));
        text.push_str(&format!(
            "{{\"call\":\"toolu_01Old{n:020}\",\"reply\":{{\"Ok\":\"Moved lines 120-180 of src/a.rs to src/b.rs, now lines 40-100.\"}}}}\n"
        ));
    }
    fs::write(&file, text).unwrap();
    let stop = AtomicBool::new(false);
    let runs: u32 = 20;
    // the first write after a long record: it cuts the record once
    let start = std::time::Instant::now();
    record(data, "kim", "toolu_01First", None, &stop).unwrap();
    let first = start.elapsed();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for n in 0..runs {
        let call = format!("toolu_01New{n:020}");
        assert_eq!(recorded(data, "kim", &call).unwrap(), None);
        record(data, "kim", &call, None, &stop).unwrap();
        record(data, "kim", &call, Some(&Ok("Moved lines 120-180 of src/a.rs to src/b.rs, now lines 40-100.".into())), &stop).unwrap();
    }
    let took = start.elapsed() / runs;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(runs), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(runs));
    let size = fs::metadata(&file).unwrap().len();
    println!("record: {kept} calls kept, file {size} B, {allocs} allocations, {bytes} bytes, {took:?} per call; first write {first:?}");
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

#[test]
fn records_written_at_once_all_stay() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    // one call's reply and others' starts, at the same time; fewer lines
    // than a record keeps
    let each = 2 * KEPT_LINES / 8 - 1;
    std::thread::scope(|s| {
        for t in 0..8 {
            s.spawn(move || {
                for n in 0..each {
                    let reply = (n % 2 == 0).then(|| Ok(format!("moved {t}-{n}")));
                    record(data, "kim", &format!("toolu_{t}_{n}"), reply.as_ref(), &AtomicBool::new(false)).unwrap();
                }
            });
        }
    });
    for t in 0..8 {
        for n in 0..each {
            let want = (n % 2 == 0).then(|| Ok(format!("moved {t}-{n}")));
            assert_eq!(recorded(data, "kim", &format!("toolu_{t}_{n}")).unwrap(), Some(want), "{t}-{n}");
        }
    }
}

#[test]
fn a_long_record_keeps_its_last_calls() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let stop = AtomicBool::new(false);
    let lines = || fs::read_to_string(calls_file(data, "kim")).unwrap().lines().count();
    let kept = |call: &str| recorded(data, "kim", call).unwrap();
    let moved = |n: usize| Some(Some(Ok(format!("moved {n}"))));
    // a call collab stopped in, 2 lines each of ended calls, one running
    record(data, "kim", "toolu_stopped", None, &stop).unwrap();
    for n in 1..KEPT_LINES {
        record(data, "kim", &format!("toolu_{n}"), None, &stop).unwrap();
        record(data, "kim", &format!("toolu_{n}"), Some(&Ok(format!("moved {n}"))), &stop).unwrap();
    }
    record(data, "kim", "toolu_running", None, &stop).unwrap();
    assert_eq!(lines(), 2 * KEPT_LINES);
    assert_eq!(kept("toolu_stopped"), Some(None));
    // the next line: the last KEPT_LINES and it stay, the rest go
    record(data, "kim", "toolu_new", None, &stop).unwrap();
    assert_eq!(lines(), KEPT_LINES + 1);
    assert!(!calls_file(data, "kim").with_extension("calls.next").exists());
    assert_eq!(kept("toolu_new"), Some(None));
    assert_eq!(kept("toolu_running"), Some(None));
    assert_eq!(kept(&format!("toolu_{}", KEPT_LINES - 1)), moved(KEPT_LINES - 1));
    // the first kept line is a reply: its call's start went, its reply stays
    let half = KEPT_LINES / 2;
    assert_eq!(kept(&format!("toolu_{half}")), moved(half));
    assert_eq!(kept(&format!("toolu_{}", half - 1)), None);
    assert_eq!(kept("toolu_stopped"), None);
    // a cut last line is dropped the same way when the record is written again
    let mut f = fs::OpenOptions::new().append(true).open(calls_file(data, "kim")).unwrap();
    f.write_all(b"{\"call\":\"toolu_cut\",\"rep").unwrap();
    record(data, "kim", "toolu_after", None, &stop).unwrap();
    assert_eq!(recorded(data, "kim", "toolu_after").unwrap(), Some(None));
}

#[test]
fn a_call_after_a_cut_record_is_kept_and_never_moves_twice() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let tree = data.join("worktrees/kim");
    fs::create_dir_all(&tree).unwrap();
    // the guard lines are there twice: a second move would match them
    fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
    fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let args = json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
    // a crash cut the last line of another call's record
    let file = calls_file(data, "kim");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "{\"call\":\"toolu_old\",\"reply\":null}\n{\"call\":\"toolu_old\",\"rep").unwrap();
    // a new call starts, moves, and collab ends before its reply is kept
    record(data, "kim", "toolu_new", None, &AtomicBool::new(false)).unwrap();
    call(data, "kim", &args.to_string(), &AtomicBool::new(false)).unwrap();
    let moved = || (fs::read_to_string(tree.join("a.rs")).unwrap(), fs::read_to_string(tree.join("b.rs")).unwrap());
    assert_eq!(moved(), ("one\ntwo\n".into(), "zero\ntwo\n".into()));
    // reopened, the same call allowed again: its effect is not known, no second move
    asked("rq_cut", "toolu_new", Some("auto"));
    answered("kim", "rq_cut", Some(&args));
    let said = call_allowed(data, "kim", "toolu_new", &args, &args.to_string()).unwrap_err();
    assert!(said.contains("its effect is not known"), "{said}");
    assert_eq!(moved(), ("one\ntwo\n".into(), "zero\ntwo\n".into()));
    // a whole line that does not read: refused, nothing runs
    fs::write(&file, "not json\n").unwrap();
    asked("rq_bad", "toolu_bad", Some("auto"));
    answered("kim", "rq_bad", Some(&args));
    let said = call_allowed(data, "kim", "toolu_bad", &args, &args.to_string()).unwrap_err();
    assert!(said.contains("damaged line"), "{said}");
    assert_eq!(moved(), ("one\ntwo\n".into(), "zero\ntwo\n".into()));
}

#[test]
fn a_stop_returns_while_a_call_waits_for_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let tree = data.join("worktrees/lea");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("a.rs"), "one\ntwo\n").unwrap();
    fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let args = json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
    asked("rq_wait", "toolu_wait", Some("auto"));
    answered("lea", "rq_wait", Some(&args));
    // another member's record write is slow on disk
    let slow = RECORDING.lock().unwrap();
    let said = std::thread::scope(|s| {
        let waiting = s.spawn(|| call_allowed(data, "lea", "toolu_wait", &args, &args.to_string()));
        // the call is running before its record waits; `calls()` is not held there
        let start = std::time::Instant::now();
        while !CALLS.try_lock().is_ok_and(|c| c.running.iter().any(|(n, ..)| n == "lea")) {
            assert!(start.elapsed() < Duration::from_secs(1), "the call held collab's call list while it waited for the record");
            std::thread::sleep(Duration::from_millis(1));
        }
        // the stop does not wait for the record lock
        let (tx, rx) = std::sync::mpsc::channel();
        s.spawn(move || {
            revoke("lea");
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(1)).expect("revoke waited for the record lock");
        drop(slow);
        waiting.join().unwrap()
    });
    let said = said.unwrap_err();
    assert!(said.contains("stopped the move"), "{said}");
    assert_eq!(fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
    assert_eq!(fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\n");
    assert_eq!(recorded(data, "lea", "toolu_wait").unwrap(), None);
}

#[test]
fn a_stop_returns_while_a_moved_call_waits_to_keep_its_reply() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let tree = data.join("worktrees/mia");
    fs::create_dir_all(&tree).unwrap();
    // the guard lines are there twice: a second move would match them
    fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
    fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let args = json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
    let moved = || (fs::read_to_string(tree.join("a.rs")).unwrap(), fs::read_to_string(tree.join("b.rs")).unwrap());
    let soon = |done: &dyn Fn() -> bool, what: &str| {
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(1), "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    asked("rq_reply", "toolu_reply", Some("auto"));
    answered("mia", "rq_reply", Some(&args));
    // the call keeps its start, then waits for another edit
    let editing = lock(&AtomicBool::new(false)).unwrap();
    let said = std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        let args = &args;
        s.spawn(move || tx.send(call_allowed(data, "mia", "toolu_reply", args, &args.to_string())).unwrap());
        soon(&|| recorded(data, "mia", "toolu_reply").unwrap() == Some(None), "no start record");
        // another member's record write is slow on disk while the call moves
        let slow = RECORDING.lock().unwrap();
        drop(editing);
        soon(&|| moved().1 == "zero\ntwo\n", "no move");
        revoke("mia");
        let said = rx.recv_timeout(Duration::from_secs(1)).expect("the call waited for the record lock after a stop");
        drop(slow);
        said
    });
    let said = said.unwrap();
    assert!(said.contains("did not keep this reply") && said.contains("does not move"), "{said}");
    assert_eq!(moved(), ("one\ntwo\n".into(), "zero\ntwo\n".into()));
    // the same call allowed again: its effect is not known, no second move
    asked("rq_reply2", "toolu_reply", Some("auto"));
    answered("mia", "rq_reply2", Some(&args));
    let said = call_allowed(data, "mia", "toolu_reply", &args, &args.to_string()).unwrap_err();
    assert!(said.contains("its effect is not known"), "{said}");
    assert_eq!(moved(), ("one\ntwo\n".into(), "zero\ntwo\n".into()));
}
