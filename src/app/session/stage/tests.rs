//! `collab web serve` with no terminal, in one process with its test. Its Git
//! is a shell script, which waits as a slow one does.
#![cfg(unix)]

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::PathBuf;
use std::process::Command;

use super::*;
use crate::platform::ipc::{self, Stream};
use crate::web::tests::Tab;

const LONG: Duration = Duration::from_secs(20);

/// Each of these holds the start until the test opens it.
pub(crate) const GIT: &str = "git";
pub(crate) const PAGE: &str = "page";

pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < end, "waited too long until {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// The project folder `kite`, ready to start: a commit, a Git identity and
/// nothing to trust.
pub(crate) struct Kite {
    dir: PathBuf,
    pub(crate) paths: Paths,
    _temp: Option<tempfile::TempDir>,
}

impl Kite {
    /// Call it before the test starts a thread. nextest runs each test in its own process.
    pub(crate) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = crate::platform::paths::canonical(temp.path()).unwrap();
        let root = dir.join("projects/kite");
        fs::create_dir_all(&root).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.invalid"],
            &["commit", "--no-gpg-sign", "--allow-empty", "-qm", "base"],
        ] {
            assert!(Command::new("git").current_dir(&root).args(args).status().unwrap().success(), "{args:?}");
        }
        fs::write(root.join("note.txt"), "before").unwrap();
        fs::create_dir(dir.join("bin")).unwrap();
        fs::create_dir(dir.join("open")).unwrap();
        let (path, git) = (std::env::var("PATH").unwrap(), dir.join("bin/git"));
        let open = dir.join("open");
        let script = format!("#!/bin/sh\n: > '{0}/git-asked'\nwhile [ ! -e '{0}/git' ]; do sleep 0.02; done\nPATH='{path}' exec git \"$@\"\n", open.display());
        fs::write(&git, script).unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        // SAFETY: no other thread of this process reads the environment yet.
        unsafe { std::env::set_var("PATH", format!("{}:{path}", dir.join("bin").display())) };
        Self { _temp: Some(temp), ..Self::at(dir) }
    }

    /// The folder that another process made.
    fn at(dir: PathBuf) -> Self {
        // SAFETY: as in `new`.
        unsafe { std::env::set_var("COLLAB_HOME", dir.join("home")) };
        let open = dir.join("open");
        let page = move |stopped: &dyn Fn() -> bool| loop {
            if stopped() {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            } else if open.join("no-page").exists() {
                return Err(io::Error::other("The page has an error."));
            } else if open.join(PAGE).exists() {
                return Ok(browser_link::refresh_tests::assets("kite"));
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(browser_link::TEST_PAGE.set(Box::new(page)).is_ok(), "one kite in a test");
        Self { paths: Paths::for_dir(&dir.join("projects/kite")).unwrap(), dir, _temp: None }
    }

    pub(crate) fn open(&self, what: &str) {
        fs::write(self.dir.join("open").join(what), "").unwrap();
    }

    fn close(&self, what: &str) {
        fs::remove_file(self.dir.join("open").join(what)).unwrap();
    }

    fn opened(&self, what: &str) -> bool {
        self.dir.join("open").join(what).exists()
    }

    fn prepared(&self) -> Prepared {
        let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
        Instance::prepare(self.paths.clone(), vec!["ann".into()], opts, false)
    }

    /// The group on a thread of its own, as `collab web serve < /dev/null` runs it.
    pub(crate) fn serve(&self) -> Served {
        let prepared = self.prepared();
        let control = prepared.control();
        let (send, ended) = mpsc::channel();
        thread::spawn(move || send.send(prepared.start_terminal(None, options(true, false), &NO_TERMINAL).and_then(Instance::wait).map(|_| ())));
        Served { control, ended }
    }

    /// The step that asks Git waits.
    pub(crate) fn serve_to_the_step(&self) -> Served {
        let served = self.serve();
        until("Git is asked", || self.opened("git-asked"));
        served
    }

    pub(crate) fn asked(&self, command: &str) -> Stream {
        let mut stream = ipc::connect(&self.paths.sock).unwrap();
        ipc::read_timeout(&stream, Some(LONG)).unwrap();
        writeln!(stream, "collab-cli person {command} ").unwrap();
        stream
    }

    fn ask(&self, command: &str) -> String {
        answer(self.asked(command))
    }

    fn json(&self, command: &str) -> serde_json::Value {
        let answer = self.ask(command);
        serde_json::from_str(&answer).unwrap_or_else(|_| panic!("{command}: {answer}"))
    }

    pub(crate) fn port(&self) -> Option<u16> {
        self.json("web")["port"].as_u64().map(|port| port as u16)
    }

    fn pair(&self) -> Tab {
        let pair = self.json("pair");
        Tab::pair(pair["port"].as_u64().unwrap() as u16, pair["code"].as_str().unwrap())
    }

    pub(crate) fn runs(&self) -> bool {
        self.ask("status").starts_with("collab runs for ")
    }

    /// Nothing of a start that ended in the stage is left.
    fn assert_ended(&self, root: bool) {
        assert!(!self.paths.data.join("db").exists() && !self.paths.sock.exists());
        assert_eq!(self.paths.data.join("root").exists(), root);
        drop(server::ProjectOwner::acquire(&self.paths).unwrap());
    }
}

pub(crate) struct Served {
    control: Control,
    ended: Receiver<io::Result<()>>,
}

impl Served {
    fn end(self) -> io::Result<()> {
        self.ended.recv_timeout(LONG).expect("the start or the group ends")
    }

    pub(crate) fn stop(self) -> io::Result<()> {
        self.control.stop();
        self.end()
    }
}

fn options(headless: bool, attended: bool) -> BrowserOptions {
    BrowserOptions { headless, attended, expected_restart: true, allowed: None, port: None }
}

fn answer(mut stream: Stream) -> String {
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// A start with no terminal asks nothing of it.
const NO_TERMINAL: TerminalDriver = TerminalDriver {
    setup: |_| unreachable!(),
    first_commit: |_, _, _| unreachable!(),
    git_identity: |_, _| unreachable!(),
    trust: |_, _| unreachable!(),
    input: |_| unreachable!(),
    title: |_| unreachable!(),
    run: |_, _, _, _| unreachable!(),
};

#[test]
fn the_group_goes_on_with_the_port_the_socket_and_the_paired_page() {
    let kite = Kite::new();
    kite.open(PAGE);
    let served = kite.serve_to_the_step();
    until("the page is served", || kite.port().is_some());
    let port = kite.port();
    let socket = kite.paths.sock.metadata().unwrap().ino();
    assert!(kite.paths.data.join("root").exists() && !kite.paths.data.join("db").exists());
    assert_eq!(kite.ask("status"), "error: This group is starting. Try again when it runs.");
    assert_eq!(kite.json("web"), serde_json::json!({ "web": true, "connected": false, "port": port }));
    let tab = kite.pair();
    until("the page is connected", || kite.json("web")["connected"] == true);
    for (path, status, body) in tab.files(&kite.paths.root) {
        assert_eq!((status.as_str(), body.as_str()), ("HTTP/1.1 403 Forbidden", r#"{"error":"starting"}"#), "{path}");
    }
    assert!(!kite.runs());

    kite.open(GIT);
    until("the group runs", || kite.runs());
    until("the group serves files", || tab.files(&kite.paths.root)[2].1 == "HTTP/1.1 200 OK");
    fs::write(kite.paths.root.join("note.txt"), "before").unwrap();
    for (path, status, body) in tab.files(&kite.paths.root) {
        assert_eq!(status, if path == "/attachment" { "HTTP/1.1 201 Created" } else { "HTTP/1.1 200 OK" }, "{path}: {body}");
    }
    assert_eq!(fs::read_to_string(kite.paths.root.join("note.txt")).unwrap(), "saved");
    assert_eq!((kite.port(), kite.paths.sock.metadata().unwrap().ino()), (port, socket));
    served.stop().unwrap();
    assert!(!kite.paths.sock.exists() && kite.paths.data.join("root").exists());
}

#[test]
fn a_program_that_asks_around_the_handover_gets_its_code() {
    let kite = Kite::new();
    let served = kite.serve_to_the_step();
    // The page is not built before the group runs.
    let early = kite.asked("pair");
    kite.open(GIT);
    until("the group runs", || kite.runs());
    early.set_nonblocking(true).unwrap();
    assert_eq!((&early).read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    early.set_nonblocking(false).unwrap();
    kite.open(PAGE);
    assert!(answer(early).starts_with(r#"{"code":""#));
    served.stop().unwrap();

    // One after the other over the whole handover: none waits for ever.
    kite.close(GIT);
    kite.close("git-asked");
    let served = kite.serve_to_the_step();
    let mut codes = 0;
    let mut after = 0;
    while after < 5 {
        if codes == 3 {
            kite.open(GIT);
        }
        let answer = kite.ask("pair");
        assert!(answer.starts_with(r#"{"code":""#), "{answer}");
        codes += 1;
        after += usize::from(codes > 3 && kite.runs());
    }
    served.stop().unwrap();
}

#[test]
fn a_start_that_ends_in_the_stage_leaves_nothing() {
    let kite = Kite::new();
    // before anything
    let prepared = kite.prepared();
    prepared.control().stop();
    let Err(error) = prepared.start_terminal(None, options(true, false), &NO_TERMINAL) else { panic!("a stopped start goes on") };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!kite.paths.data.exists());

    // while Git, the page and a program wait
    let served = kite.serve_to_the_step();
    let waiting = kite.asked("pair");
    assert_eq!(served.stop().unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(answer(waiting).starts_with("error: "));
    kite.assert_ended(false);

    // Ctrl+C
    kite.close("git-asked");
    let served = kite.serve_to_the_step();
    // SAFETY: the stage handles SIGINT by now, as the step runs after its start.
    assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
    assert_eq!(served.end().unwrap_err().kind(), io::ErrorKind::Interrupted);
    kite.assert_ended(false);

    // a step for the person, with a page that is never ready
    kite.open(GIT);
    let launch = kite.paths.root.join(".mcp.json");
    fs::write(&launch, r#"{"mcpServers":{"fixture":{"command":"fixture"}}}"#).unwrap();
    let step = trust::unanswered(&kite.paths.root);
    assert_eq!(kite.serve().end().unwrap_err().to_string(), step);
    kite.assert_ended(false);

    // the step's own text goes before the page's error, which ends the start alone
    kite.open("no-page");
    assert_eq!(kite.serve().end().unwrap_err().to_string(), step);
    kite.assert_ended(false);
    fs::remove_file(launch).unwrap();
    kite.close(GIT);
    kite.close("git-asked");
    let served = kite.serve_to_the_step();
    let waiting = answer(kite.asked("pair"));
    assert!(waiting.starts_with("error: "), "{waiting}");
    kite.open(GIT);
    assert_eq!(served.end().unwrap_err().to_string(), "The page has an error.");
    kite.assert_ended(false);

    // the `root` of an earlier run
    fs::write(kite.paths.data.join("root"), "an earlier run\n").unwrap();
    assert!(kite.serve().end().is_err());
    kite.assert_ended(true);
    assert_eq!(fs::read_to_string(kite.paths.data.join("root")).unwrap(), "an earlier run\n");
}

/// The step of a terminal sees whether a stage runs beside it.
const TERMINAL: TerminalDriver = TerminalDriver {
    git_identity: |paths, _| {
        assert!(!ipc::has_listener(&paths.sock).unwrap(), "a start in a terminal has no stage");
        fs::write(paths.root.join("asked"), "").unwrap();
        Ok(true)
    },
    input: |_| Ok(false),
    title: |_| (),
    run: |app, _, _, _| (app, Ok(())),
    ..NO_TERMINAL
};

/// `collab web serve` in a terminal, and `collab` in a terminal or in Tern
/// whatever its input and output are. The second start of each is as after
/// a restart: its data is there.
#[test]
fn a_start_in_a_terminal_or_in_tern_has_no_stage() {
    let kite = Kite::new();
    kite.open(GIT);
    kite.open(PAGE);
    for (headless, attended) in [(true, true), (true, true), (false, true), (false, true), (false, false)] {
        let instance = kite.prepared().start_terminal(None, options(headless, attended), &TERMINAL).unwrap();
        assert!(kite.paths.data.join("db").exists());
        if headless {
            instance.stop().unwrap()
        } else {
            instance.wait().unwrap()
        };
        fs::remove_file(kite.paths.root.join("asked")).expect("the terminal's step ran");
    }
}

/// Not a test: `collab web serve` of the next one, which `/restart` starts again.
#[test]
#[ignore = "started by a_restart_with_no_terminal_keeps_the_port_and_the_page"]
fn restarting_program() {
    let kite = Kite::at(std::env::var_os("COLLAB_TEST_KITE").unwrap().into());
    let mut instance = kite.prepared().start_terminal(None, options(true, false), &NO_TERMINAL).unwrap();
    if !kite.opened("restarted") {
        until("the test wants the restart", || kite.opened("restart"));
        kite.open("restarted");
        instance.app().submit("/restart");
    }
    let Outcome { restart, web } = instance.wait().unwrap();
    if restart {
        let mut again = Command::new(std::env::current_exe().unwrap());
        again.args(std::env::args_os().skip(1));
        // The new process waits at the same step, and its page is not ready.
        kite.close(PAGE);
        kite.close(GIT);
        let web = web.expect("the page's port goes on");
        web.arm().unwrap();
        panic!("{}", crate::platform::proc::exec(&mut again));
    }
}

/// Ends with a test that fails too.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_restart_with_no_terminal_keeps_the_port_and_the_page() {
    let kite = Kite::new();
    kite.open(PAGE);
    let name = format!("{}::restarting_program", module_path!().split_once("::").unwrap().1);
    let mut program = Command::new(std::env::current_exe().unwrap());
    program.args(["--exact", &name, "--ignored", "--nocapture"]).env("COLLAB_TEST_KITE", &kite.dir).stdin(std::process::Stdio::null());
    let mut program = Child(program.stdout(std::process::Stdio::null()).spawn().unwrap());
    until("Git is asked", || kite.opened("git-asked"));
    until("the page is served", || kite.port().is_some());
    let tab = kite.pair();
    kite.open(GIT);
    until("the group runs", || kite.runs());

    let old = kite.paths.sock.metadata().unwrap().ino();
    kite.open("restart");
    until("the new process listens", || kite.paths.sock.metadata().is_ok_and(|sock| sock.ino() != old));
    assert_eq!(kite.ask("status"), "error: This group is starting. Try again when it runs.");
    assert_eq!(kite.port(), Some(tab.port), "before its page is built");
    let waiting = kite.asked("pair");
    kite.open(GIT);
    until("the group runs again", || kite.runs());
    kite.open(PAGE);
    let pair: serde_json::Value = serde_json::from_str(&answer(waiting)).unwrap();
    assert_eq!(pair["port"], tab.port);
    let back = Tab::resume(tab.port, tab.key);
    until("the page is connected again", || kite.json("web")["connected"] == true);
    drop(back);

    // SAFETY: a signal to the child that this test started and did not wait for.
    assert_eq!(unsafe { libc::kill(program.0.id() as i32, libc::SIGINT) }, 0);
    until("the program ends", || program.0.try_wait().unwrap().is_some());
    assert!(!kite.paths.sock.exists());
}

/// Prints the median time of `web` and `pair` before and after the group runs.
#[test]
#[ignore = "a measurement"]
fn answer_times() {
    let kite = Kite::new();
    kite.open(PAGE);
    let served = kite.serve_to_the_step();
    until("the page is served", || kite.port().is_some());
    let measure = |when: &str| {
        for command in ["web", "pair"] {
            let mut times: Vec<_> = (0..500)
                .map(|_| {
                    let start = Instant::now();
                    assert!(kite.ask(command).starts_with('{'));
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            println!("{when}: {command} p50 {:?} p95 {:?}, {} calls", times[times.len() / 2], times[times.len() * 95 / 100], times.len());
        }
    };
    measure("in the stage");
    kite.open(GIT);
    until("the group runs", || kite.runs());
    measure("in the group");
    served.stop().unwrap();
}
