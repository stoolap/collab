use super::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use crate::runtime::hub::Hub;
use crate::runtime::server::{self, Local, Server};
use serde_json::value::RawValue;

/// Set for a process of these tests: the group's socket.
const SOCKET: &str = "COLLAB_TEST_VERIFY_SOCKET";
/// Files that the commands and the tests share.
const BEAT: &str = "beat";
const GO: &str = "go";

/// `name` beside the socket: in the test's own folder wherever the command
/// runs, and outside the worktree, which must not change.
fn beside(sock: impl AsRef<Path>, name: &str) -> PathBuf {
    let sock = sock.as_ref();
    assert!(sock.is_absolute(), "{}", sock.display());
    sock.with_file_name(name)
}

/// A group that runs, with ann on task 1 in her worktree.
struct Group {
    hub: Arc<Hub>,
    server: Option<Server>,
    paths: Paths,
    tree: PathBuf,
    _dir: tempfile::TempDir,
}

impl Drop for Group {
    fn drop(&mut self) {
        self.close();
    }
}

impl Group {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::paths::canonical(dir.path()).unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&root).args(args).status().unwrap().success(), "git {args:?}");
        git(&["init", "-qb", "main"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qm", "first", "--allow-empty"]);
        let paths = Paths::new(root.clone(), root.join("sock"));
        let (hub, server) = server::start(&paths).unwrap();
        hub.set_roster(vec!["ann".into()]);
        let tree = paths.data.join("worktrees").join("ann");
        git(&["worktree", "add", "-qb", "collab/ann", tree.to_str().unwrap()]);
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let task = RawValue::from_string(r#"{"title":"lexer","claim":true}"#.into()).unwrap();
        let (text, failed) = ann.call("task", Some(&task), "1", &AtomicBool::new(false));
        assert!(!failed, "{text}");
        Self { hub, server: Some(server), paths, tree, _dir: dir }
    }

    fn close(&mut self) {
        if let Some(server) = self.server.take() {
            server.close().unwrap();
        }
    }

    fn request(&self, helper: &str) -> Request {
        let exe = std::env::current_exe().unwrap().into_os_string().into_string().unwrap();
        let argv = [&exe, "--exact", &format!("cli::verify::tests::{helper}"), "--ignored", "--nocapture"].map(str::to_owned).to_vec();
        Request { member: "ann".into(), task: None, argv, dir: self.tree.clone() }
    }

    /// Runs `helper` in the worktree: the exit code and what it printed.
    fn verify(&self, helper: &str) -> (i32, String) {
        verify_at(&self.paths.sock, &self.request(helper))
    }

    fn rows(&self) -> String {
        rows(&self.hub)
    }

    fn until(&self, what: &str, ready: impl Fn() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(15), "{what}: {}", self.rows());
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn beat(&self) -> u64 {
        std::fs::metadata(beside(&self.paths.sock, BEAT)).map_or(0, |file| file.len())
    }

    /// Waits until no process of the command writes any more.
    fn quiet(&self) {
        let start = Instant::now();
        loop {
            let before = self.beat();
            thread::sleep(Duration::from_millis(400));
            if before == self.beat() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "the command still runs");
        }
    }
}

fn verify_at(sock: &Path, request: &Request) -> (i32, String) {
    let mut out = Vec::new();
    let code = verify(ipc::connect(sock).unwrap(), request, &mut out).unwrap();
    (code, String::from_utf8(out).unwrap())
}

fn rows(hub: &Hub) -> String {
    let mut out = String::new();
    hub.read(|s| s.query("SELECT result, reason FROM receipts ORDER BY id", 4096, &mut out)).unwrap();
    out.replacen("result | reason", "", 1).trim().to_owned()
}

// The commands that the tests run: this binary again, on each system.

#[test]
#[ignore = "a command of the other tests"]
fn helper_talks() {
    println!("in {}", std::env::current_dir().unwrap().display());
    for n in 0..40 {
        println!("line {n}");
    }
    eprintln!("the end");
    std::process::exit(3);
}

/// Its child writes too, so a kill of the first process alone shows.
#[test]
#[ignore = "a command of the other tests"]
fn helper_beats() {
    let Some(sock) = std::env::var_os(SOCKET) else { return };
    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe).args(["--exact", "cli::verify::tests::helper_beats_below", "--ignored"]).spawn().unwrap();
    beats(&beside(sock, BEAT));
    child.wait().unwrap();
}

#[test]
#[ignore = "a command of the other tests"]
fn helper_beats_below() {
    if let Some(sock) = std::env::var_os(SOCKET) {
        beats(&beside(sock, BEAT));
    }
}

fn beats(to: &Path) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        let mut file = OpenOptions::new().append(true).create(true).open(to).unwrap();
        file.write_all(b".").unwrap();
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "a command of the other tests"]
fn helper_waits() {
    let Some(sock) = std::env::var_os(SOCKET) else { return };
    std::fs::write(beside(&sock, BEAT), "started").unwrap();
    let (go, start) = (beside(&sock, GO), Instant::now());
    while !go.exists() && start.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(10));
    }
    println!("went on");
    std::process::exit(4);
}

/// A process of its own that is `collab verify`: a request on its stdin.
#[test]
#[ignore = "a command of the other tests"]
fn helper_client() {
    let Some(sock) = std::env::var_os(SOCKET) else { return };
    let request = serde_json::from_reader(io::stdin()).unwrap();
    let (code, out) = verify_at(Path::new(&sock), &request);
    println!("{out}");
    std::process::exit(code);
}

/// Starts `helper` under a `collab verify` that is a process of its own.
fn client(group: &Group, helper: &str) -> Child {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "cli::verify::tests::helper_client", "--ignored", "--nocapture"]);
    cmd.env(SOCKET, &group.paths.sock).current_dir(&group.tree);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &group.request(helper)).unwrap();
    child
}

#[test]
fn a_run_gives_the_end_of_its_output_its_log_and_its_exit_code() {
    let group = Group::new();
    let (code, out) = group.verify("helper_talks");
    assert_eq!(code, 3, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    let last: Vec<String> = (26..40).map(|n| format!("line {n}")).collect();
    assert_eq!(lines[..14], last, "{out}");
    assert_eq!(lines[14], "the end");
    let log = lines[15].strip_prefix("Output: ").unwrap();
    // the test itself runs in another folder than the request names
    let from = format!("in {}\nline 0\n", group.tree.display());
    let log = std::fs::read_to_string(log).unwrap().replace("\r\n", "\n");
    assert!(log.contains(&from), "{from}{log}");
    assert!(lines[16].starts_with("Saved for task 1 at ") && lines[16].contains(": fail ") && lines[16].ends_with(" (exit status: 3)."), "{out}");
    assert_eq!(lines[17], "Commit and rebase first. The result counts at this commit. A later commit or a rebase needs a new run.");
    assert_eq!(lines.len(), 18);
    assert_eq!(group.rows(), "fail | exit status: 3");
}

#[test]
fn a_command_that_is_not_there_is_not_run() {
    let group = Group::new();
    let request = Request { argv: vec!["no-such-program-of-collab".into()], ..group.request("") };
    let (code, out) = verify_at(&group.paths.sock, &request);
    assert_eq!(code, NOT_STARTED);
    assert!(out.starts_with("`no-such-program-of-collab` could not start: ") && out.contains(": not run (it could not start: "), "{out}");
    assert!(group.rows().starts_with("not run | it could not start: "), "{}", group.rows());
}

#[test]
fn a_stop_ends_the_command_with_what_it_started() {
    let group = Group::new();
    let run = client(&group, "helper_beats");
    group.until("the command did not start", || group.beat() > 4);
    group.hub.stop_checks(&["ann".into()]);
    let out = run.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success() && text.contains(": stopped (/stop)."), "{text}");
    group.quiet();
    assert_eq!(group.rows(), "stopped | /stop");
}

#[test]
fn a_killed_verify_leaves_no_command_and_an_unknown_result() {
    let group = Group::new();
    let mut run = client(&group, "helper_beats");
    group.until("the command did not start", || group.beat() > 4);
    run.kill().unwrap();
    run.wait().unwrap();
    group.until("the row is open", || !group.rows().starts_with("running"));
    group.quiet();
    assert_eq!(group.rows(), "unknown | its `collab verify` ended first");
}

#[test]
fn a_command_goes_on_when_collab_closes_and_says_that_its_result_is_not_kept() {
    let mut group = Group::new();
    let run = client(&group, "helper_waits");
    group.until("the command did not start", || group.beat() > 0);
    group.close();
    std::fs::write(beside(&group.paths.sock, GO), "").unwrap();
    let out = run.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(4), "{text}");
    assert!(text.contains("went on") && text.contains("Collab closed before it stored this result. Run the command again."), "{text}");
}

#[test]
fn a_log_keeps_the_start_and_the_end_of_a_long_output() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    let written = |parts: &[&str]| {
        let mut log = Log { file: File::create(&path).unwrap(), half: 8, head: 0, end: VecDeque::new(), all: 0 };
        parts.iter().for_each(|part| log.add(part.as_bytes()));
        let last = log.finish();
        (std::fs::read_to_string(&path).unwrap(), last)
    };
    assert_eq!(written(&["one\n", "two\n"]), ("one\ntwo\n".into(), "one\ntwo".into()));
    assert_eq!(written(&["one\ntwo\nthr", "ee\nfo"]), ("one\ntwo\nthree\nfo".into(), "three\nfo".into()));
    let cut = "one\ntwo\n\n[collab left out 7 bytes here]\nour\nfive";
    assert_eq!(written(&["one\ntwo\nthree\nf", "our\nfive"]), (cut.into(), "our\nfive".into()));
}
