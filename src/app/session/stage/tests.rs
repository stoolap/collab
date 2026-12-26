//! `collab web serve` with no terminal, in one process with its test. Its Git
//! is a shell script, which waits as a slow one does.
#![cfg(unix)]

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::PathBuf;
use std::process::Command;

mod terminate;
use terminate::terminate;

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

/// The project folder `kite`.
pub(crate) struct Kite {
    dir: PathBuf,
    pub(crate) paths: Paths,
    /// A first start asks for the provider.
    setup: bool,
    _temp: Option<tempfile::TempDir>,
}

impl Kite {
    /// Ready to start: a commit, a Git identity and nothing to trust.
    pub(crate) fn new() -> Self {
        let kite = Self::folder();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.invalid"],
            &["commit", "--no-gpg-sign", "--allow-empty", "-qm", "base"],
        ] {
            kite.git(args);
        }
        kite.close(GIT);
        kite.close("git-asked");
        Self { setup: false, ..kite }
    }

    /// A folder that every step has a question for, on a machine with a
    /// signed-in Claude Code and no other provider. Its Git is open. Call it
    /// before the test starts a thread: nextest runs each test in its own process.
    fn folder() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = crate::platform::paths::canonical(temp.path()).unwrap();
        for folder in ["projects/kite", "bin", "open", "person"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        fs::write(dir.join("projects/kite/note.txt"), "before").unwrap();
        let path = std::env::var("PATH").unwrap();
        let open = dir.join("open").display().to_string();
        let git = format!(": > '{open}/git-asked'\nwhile [ ! -e '{open}/git' ]; do sleep 0.02; done\nPATH='{path}' exec git \"$@\"");
        let claude = format!("echo \"$*\" >> '{open}/claude'\n[ \"$*\" = 'auth status' ] && echo '{{\"loggedIn\":true}}'");
        for (name, script) in [("git", git), ("claude", claude), ("agy", "exit 1".into())] {
            let file = dir.join("bin").join(name);
            fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        // SAFETY: no other thread of this process reads the environment yet.
        unsafe {
            std::env::set_var("PATH", format!("{}:{path}", dir.join("bin").display()));
            std::env::set_var("HOME", dir.join("person"));
            std::env::set_var("GIT_CONFIG_GLOBAL", dir.join("person/gitconfig"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            for key in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
                std::env::remove_var(key);
            }
        }
        let kite = Self { _temp: Some(temp), setup: true, ..Self::at(dir) };
        kite.open(GIT);
        kite
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").current_dir(&self.paths.root).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// A launch file, which needs trust.
    fn launch(&self) -> PathBuf {
        let launch = self.paths.root.join(".mcp.json");
        fs::write(&launch, r#"{"mcpServers":{"fixture":{"command":"fixture"}}}"#).unwrap();
        launch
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
        Self { paths: Paths::for_dir(&dir.join("projects/kite")).unwrap(), dir, setup: false, _temp: None }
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
        Instance::prepare(self.paths.clone(), vec!["ann".into()], opts, self.setup)
    }

    /// The group on a thread of its own, as `collab web serve < /dev/null` runs it.
    pub(crate) fn serve(&self) -> Served {
        let prepared = self.prepared();
        let control = prepared.control();
        let (send, ended) = mpsc::channel();
        // As large as a main thread's: a debug build's screens need it.
        let thread = thread::Builder::new().stack_size(8 << 20);
        thread.spawn(move || send.send(prepared.run_terminal(None, options(true, false), &NO_TERMINAL).map(|outcome| outcome.reopen))).unwrap();
        Served { control, ended }
    }

    /// The group and its paired page, while the first step waits.
    fn serve_to_the_page(&self) -> (Served, Tab) {
        self.open(PAGE);
        let served = self.serve();
        until("the group listens", || ipc::has_listener(&self.paths.sock).unwrap_or(false));
        (served, self.pair())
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

    /// The socket's file is there before the group listens on it.
    fn wait_for_the_group(&self) {
        until("the group runs", || ipc::has_listener(&self.paths.sock).unwrap_or(false) && self.runs());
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
    /// `Outcome::reopen`
    ended: Receiver<io::Result<bool>>,
}

impl Served {
    fn end(self) -> io::Result<bool> {
        self.ended.recv_timeout(LONG).expect("the start or the group ends")
    }

    pub(crate) fn stop(self) -> io::Result<()> {
        self.control.stop();
        self.end().map(|reopen| assert!(!reopen))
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
    let mut tab = kite.pair();
    until("the page is connected", || kite.json("web")["connected"] == true);
    for (path, status, body) in tab.files(&kite.paths.root) {
        assert_eq!((status.as_str(), body.as_str()), ("HTTP/1.1 403 Forbidden", r#"{"error":"starting"}"#), "{path}");
    }
    assert!(!kite.runs());

    kite.open(GIT);
    until("the group runs", || kite.runs());
    // When Git is slow, a start screen takes the page's first hello. The
    // group's screen then asks for another one, and closes a page that does
    // not answer in a second.
    tab.shows("dock.line");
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

    // SIGTERM, which is no failure
    kite.close("git-asked");
    let served = kite.serve_to_the_step();
    terminate();
    served.end().unwrap();
    kite.assert_ended(false);

    // the page's error, while a step waits for the person on it
    kite.open(GIT);
    let launch = kite.launch();
    let served = kite.serve();
    until("the group listens", || ipc::has_listener(&kite.paths.sock).unwrap_or(false));
    let waiting = kite.asked("pair");
    kite.open("no-page");
    assert_eq!(served.end().unwrap_err().to_string(), "The page has an error.");
    assert!(answer(waiting).starts_with("error: "));
    kite.assert_ended(false);

    // and while Git does
    fs::remove_file(launch).unwrap();
    kite.close(GIT);
    assert_eq!(kite.serve().end().unwrap_err().to_string(), "The page has an error.");
    kite.assert_ended(false);

    // the `root` of an earlier run
    fs::write(kite.paths.data.join("root"), "an earlier run\n").unwrap();
    assert!(kite.serve().end().is_err());
    kite.assert_ended(true);
    assert_eq!(fs::read_to_string(kite.paths.data.join("root")).unwrap(), "an earlier run\n");
}

const START: &str = "main.setup.step.actions.main";
const CREATE: &str = "main.setup.step.actions.create";
const SHARED: &str = "main.setup.step.actions.tail.shared";
const SAVE: &str = "main.setup.step.actions.confirm";
const TRUST: &str = "main.setup.step.actions.trust";
const EXIT: &str = "main.setup.step.actions.tail.exit";

const SETUP: &str = "start.setup";
const COMMIT: &str = "start.first-commit";

/// What the first step says of the provider that it has chosen.
const READY: &str = "Claude Code is installed and signed in.";

/// Answers the first step, up to the next one.
fn choose_claude(tab: &mut Tab) {
    assert_eq!(tab.shows(READY), SETUP);
    thread::sleep(setup::GUARD + Duration::from_millis(50));
    tab.click(SETUP, START);
    assert_eq!(tab.shows("Create the first commit"), COMMIT);
}

#[test]
fn the_page_answers_each_step_and_goes_on_to_the_group() {
    let kite = Kite::folder();
    kite.launch();
    let (served, mut tab) = kite.serve_to_the_page();
    let port = kite.port();
    let starts = |step: &str| {
        assert_eq!(kite.ask("status"), "error: This group is starting. Try again when it runs.", "{step}");
        assert!(!kite.paths.data.join("db").exists(), "{step}");
        // No member runs, and no program of the person reads the folder.
        let claude = fs::read_to_string(kite.dir.join("open/claude")).unwrap();
        assert!(claude.lines().all(|args| args == "auth status"), "{step}: {claude}");
    };
    choose_claude(&mut tab);
    starts(COMMIT);
    assert!(!kite.paths.root.join(".git").exists());

    tab.click(COMMIT, CREATE);
    let identity = tab.shows("field0");
    assert_eq!(identity, "start.git-identity");
    starts(&identity);
    for (i, text) in ["Page Person", "page@example.invalid"].into_iter().enumerate() {
        let id = format!("main.setup.step.field{i}.input");
        tab.event(serde_json::json!({ "ev": "focus", "sf": identity, "id": id }));
        tab.event(serde_json::json!({ "ev": "edit", "sf": identity, "id": id, "from": 0, "to": 0, "text": text, "cursor": text.len(), "len": 0 }));
        tab.shows(text);
    }
    tab.click(&identity, SAVE);
    let trust = tab.shows("Trust repository");
    assert_eq!(trust, "start.trust");
    assert_eq!(kite.git(&["log", "-1", "--format=%an <%ae>"]).trim(), "Page Person <page@example.invalid>");
    starts(&trust);

    // The answers of the other steps, and what the group's own screen sends.
    tab.click(COMMIT, CREATE);
    tab.click(COMMIT, EXIT);
    tab.click(SETUP, START);
    tab.click(&trust, CREATE);
    tab.click(&trust, "dock.line.send");
    tab.event(serde_json::json!({ "ev": "submit", "sf": trust, "id": "dock.composer.input", "text": "hello" }));
    tab.event(serde_json::json!({ "ev": "action", "sf": "collab", "id": TRUST, "act": "click" }));
    thread::sleep(Duration::from_millis(300));
    starts("after other answers");
    assert!(TrustReview::needed(&kite.paths).is_some());

    tab.click(&trust, TRUST);
    tab.shows("dock.line");
    assert!(TrustReview::needed(&kite.paths).is_none() && kite.runs());
    assert_eq!((kite.port(), &kite.json("web")["connected"]), (port, &serde_json::json!(true)), "the same page, with one code");
    served.stop().unwrap();
    assert_eq!(tab.closed(), 4001);
}

/// Collab Desktop protects the git config and hooks of a repository that is
/// there when it makes the container.
#[test]
fn a_container_that_makes_the_repository_ends_before_a_member_starts() {
    let mut kite = Kite::folder();
    kite.git(&["config", "--global", "user.name", "Test"]);
    kite.git(&["config", "--global", "user.email", "test@example.invalid"]);
    crate::platform::run::in_container(|| {
        let (served, mut tab) = kite.serve_to_the_page();
        choose_claude(&mut tab);
        tab.click(COMMIT, CREATE);
        assert!(served.end().unwrap(), "it asks for a new container");
        tab.closed();
        assert_eq!(kite.git(&["rev-list", "--count", "HEAD"]).trim(), "1");
        assert_eq!(kite.git(&["worktree", "list"]).lines().count(), 1);
        assert!(!kite.paths.root.join(".git/collab.lock").exists());
        kite.assert_ended(false);

        // The next one asks for neither the provider nor the first commit.
        kite.setup = !kite.paths.has_group();
        let (served, mut tab) = kite.serve_to_the_page();
        tab.shows("dock.line");
        assert!(kite.runs() && kite.paths.root.join(".git/collab.lock").exists());
        served.stop().unwrap();
        assert_eq!(kite.git(&["branch", "--list", "collab*", "--format=%(refname:short)"]).trim(), "collab-docker/ann");
    });
}

#[test]
fn a_container_that_makes_no_repository_goes_on_in_the_shared_directory() {
    let kite = Kite::folder();
    crate::platform::run::in_container(|| {
        let (served, mut tab) = kite.serve_to_the_page();
        choose_claude(&mut tab);
        tab.click(COMMIT, SHARED);
        tab.shows("dock.line");
        assert!(kite.runs() && !kite.paths.root.join(".git").exists());
        served.stop().unwrap();
    });
}

/// The members would work beside a repository with no protection.
#[test]
fn a_repository_made_during_the_first_commit_step_ends_a_shared_start_too() {
    let kite = Kite::folder();
    kite.git(&["config", "--global", "user.name", "Test"]);
    kite.git(&["config", "--global", "user.email", "test@example.invalid"]);
    crate::platform::run::in_container(|| {
        let (served, mut tab) = kite.serve_to_the_page();
        choose_claude(&mut tab);
        kite.git(&["init", "-q"]);
        tab.click(COMMIT, SHARED);
        assert!(served.end().unwrap());
        kite.assert_ended(false);
    });
}

/// Opens the row `index` of the first step, which says `offer` of it.
fn open_row(tab: &mut Tab, index: usize, offer: &str) {
    tab.click(SETUP, &format!("main.setup.step.rows.row-{index}"));
    tab.shows(offer);
    thread::sleep(setup::GUARD + Duration::from_millis(50));
    tab.click(SETUP, START);
}

#[test]
fn the_page_gets_openais_window_for_a_browser_elsewhere() {
    let kite = Kite::folder();
    let (served, mut tab) = kite.serve_to_the_page();
    tab.shows(READY);
    open_row(&mut tab, 2, "The saved sign-in no longer works. Sign in again.");
    tab.shows("Then open the ChatGPT sign-in page.");
    tab.write("\x0b"); // Ctrl+K: the key's field
    tab.shows("Enter an API key to start 3 members.");
    tab.paste("fake-key-SECRET");
    tab.shows("15 characters");
    assert!(!tab.seen.contains("SECRET"));
    served.stop().unwrap_err();
    kite.assert_ended(false);
    kite.assert_kept_nowhere("SECRET");
}

const SUBMIT: &str = "main.setup.step.actions.submit";
const BACK: &str = "main.setup.step.actions.tail.back";
const LOGIN_CLAUDE: &str = "Claude Code is installed but not signed in.";
const LOGIN_AGY: &str = "Antigravity is installed but not signed in.";
const CLAUDE_LINK: &str = "https://claude.ai/oauth/authorize?state=fixture";
const AGY_LINK: &str = "https://accounts.google.com/o/oauth2/auth?state=fixture";

impl Kite {
    /// `folder`, with neither tool signed in. Their sign-ins do as the real
    /// ones were seen to with an empty home: Claude Code 2.1.358 opens a
    /// browser, refuses a part of a code and waits, and ends at a wrong one;
    /// agy 1.6.4 ends at each wrong one. Both repeat the code here.
    fn signed_out(link: &str) -> Self {
        let kite = Self::folder();
        let open = kite.dir.join("open").display().to_string();
        let start = format!("echo \"$$\" > '{open}/pid'\nenv > '{open}/env'\npwd > '{open}/pwd'\nprintf '%s\\n' \"$*\" > '{open}/args'");
        let claude = format!(
            "case \"$*\" in
            'auth status') [ -e '{open}/claude-in' ] && echo '{{\"loggedIn\":true}}' || {{ echo '{{\"loggedIn\":false}}'; exit 1; }};;
            'auth login')
                {start}
                \"${{BROWSER:-xdg-open}}\" https://browser.invalid
                printf 'If the browser did not open, visit:\\n{link}\\nPaste code here if prompted > '
                while read -r code; do
                    printf '%s\\n' \"$code\" >> '{open}/codes'
                    case $code in
                        good#*) : > '{open}/claude-in'; echo \"Login successful: $code\"; exit 0;;
                        *'#'*) echo \"Could not log in: $code\"; exit 1;;
                        *) echo \"That doesn't look like the full code. Copy all of it: $code\";;
                    esac
                done
                exec sleep 60;;
            esac"
        );
        let agy = format!(
            "case \"$*\" in
            'login --status') [ -e '{open}/agy-in' ];;
            'login --no-browser')
                {start}
                printf 'Open this URL:\\n\\n  {link}\\n\\nPaste the authorization code and press Enter:\\n'
                read -r code || exit 1
                printf '%s\\n' \"$code\" >> '{open}/codes'
                case $code in 4/good*) : > '{open}/agy-in'; exit 0;; esac
                echo \"Error: $code\"; exit 1;;
            *) : > '{open}/browser'; exit 1;;
            esac"
        );
        let browser = format!(": > '{open}/browser'");
        for (name, script) in [("claude", &claude), ("agy", &agy), ("xdg-open", &browser), ("open", &browser)] {
            let file = kite.dir.join("bin").join(name);
            fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        // SAFETY: as in `folder`. A host with a display opens nothing either.
        unsafe {
            std::env::set_var("DISPLAY", ":77");
            std::env::set_var("WAYLAND_DISPLAY", "fixture");
            for key in ["BROWSER", "ANTHROPIC_API_KEY"] {
                std::env::remove_var(key);
            }
        }
        kite
    }

    fn read(&self, what: &str) -> String {
        fs::read_to_string(self.dir.join("open").join(what)).unwrap()
    }

    /// The sign-in that ran is over, was given no code but by its input, and
    /// opened nothing.
    fn assert_sign_in_ended(&self) {
        let pid = self.read("pid").trim().parse().unwrap();
        until("the sign-in is over", || !crate::platform::proc::group_left(pid));
        assert!(!self.opened("browser"), "the host opened a browser");
        assert!(!self.read("env").contains("SECRET") && !self.read("args").contains("SECRET"));
        assert!(!self.read("env").lines().any(|line| line.starts_with("DISPLAY=") || line.starts_with("WAYLAND_DISPLAY=")));
        // before trust: outside the project
        assert_eq!(self.read("pwd").trim(), self.dir.join("person").to_str().unwrap());
    }

    /// No file but the fake tools' own record holds `secret`.
    fn assert_kept_nowhere(&self, secret: &str) {
        let mut folders = vec![self.dir.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().map(Result::unwrap) {
                let (path, kind) = (entry.path(), entry.file_type().unwrap());
                if kind.is_dir() {
                    folders.push(path);
                } else if kind.is_file() && !path.ends_with("open/codes") {
                    assert!(!String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(secret), "{path:?}");
                }
            }
        }
    }
}

fn paste_code(tab: &mut Tab, code: &str) {
    tab.paste(code);
    tab.shows(&format!("{} characters", code.len()));
    tab.click(SETUP, SUBMIT);
}

#[test]
fn the_page_signs_in_to_claude_code_with_a_code() {
    let kite = Kite::signed_out(CLAUDE_LINK);
    // the fake opens a browser when nothing stops it
    let mut control = Command::new("claude");
    let mut control = Child(control.args(["auth", "login"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn().unwrap());
    until("the browser opens", || kite.opened("browser"));
    control.0.kill().unwrap();
    kite.close("browser");

    let (served, mut tab) = kite.serve_to_the_page();
    tab.shows("Choose a provider");
    open_row(&mut tab, 1, LOGIN_CLAUDE);
    tab.shows("Sign in to Claude Code in your browser.");
    tab.write("\r");
    tab.shows("Submit code");
    assert!(tab.seen.contains(CLAUDE_LINK));
    // part of a code: the tool waits for another
    paste_code(&mut tab, "half-SECRET");
    tab.shows("Claude Code did not accept this code.");
    // a wrong one ends it
    paste_code(&mut tab, "wrong#SECRET");
    tab.shows("Claude Code could not sign in with this code.");
    kite.assert_sign_in_ended();
    tab.click(SETUP, BACK);
    open_row(&mut tab, 1, LOGIN_CLAUDE);
    tab.shows("Sign in to Claude Code in your browser.");
    tab.write("\r");
    tab.shows("Submit code");
    // typed, not pasted, with the letters that are keys of the other steps
    tab.write("good#rCo/aSECRET");
    tab.shows("16 characters");
    tab.write("\r");
    tab.shows("Checked: 1 ready.");
    assert_eq!(kite.read("codes"), "half-SECRET\nwrong#SECRET\ngood#rCo/aSECRET\n");
    kite.assert_sign_in_ended();
    assert!(!tab.seen.contains("SECRET"));
    served.stop().unwrap_err();
    kite.assert_ended(false);
    kite.assert_kept_nowhere("SECRET");
}

#[test]
fn the_page_signs_in_to_antigravity_with_a_code() {
    let kite = Kite::signed_out(AGY_LINK);
    let (served, mut tab) = kite.serve_to_the_page();
    tab.shows("Choose a provider");
    for (code, then) in [("4/wrong-SECRET", "Antigravity could not sign in with this code."), ("4/good-SECRET", "Checked: 1 ready.")] {
        open_row(&mut tab, 0, LOGIN_AGY);
        tab.shows("Sign in to Antigravity in your browser.");
        tab.write("\r");
        tab.shows("Submit code");
        paste_code(&mut tab, code);
        tab.shows(then);
        kite.assert_sign_in_ended();
        if !kite.opened("agy-in") {
            tab.click(SETUP, BACK);
        }
    }
    assert_eq!((kite.read("codes").as_str(), kite.read("args").trim()), ("4/wrong-SECRET\n4/good-SECRET\n", "login --no-browser"));
    assert!(tab.seen.contains(AGY_LINK) && !tab.seen.contains("SECRET"));
    served.stop().unwrap_err();
    kite.assert_kept_nowhere("SECRET");
}

/// Only a link to the provider's own page is shown.
#[test]
fn the_page_says_what_to_run_when_the_tool_gives_no_link() {
    let kite = Kite::signed_out("http://claude.ai/oauth/authorize?state=other");
    let (served, mut tab) = kite.serve_to_the_page();
    tab.shows("Choose a provider");
    open_row(&mut tab, 0, LOGIN_AGY);
    tab.shows("Sign in to Antigravity in your browser.");
    tab.write("\r");
    tab.shows("Waiting for Antigravity sign-in");
    until("the tool waits", || kite.opened("args"));
    let pid: i32 = kite.read("pid").trim().parse().unwrap();
    // SAFETY: the group of the fake tool, which this test started.
    assert_eq!(unsafe { libc::kill(-pid, libc::SIGTERM) }, 0);
    tab.shows("Antigravity gave no sign-in link. Run agy login in another terminal.");
    assert!(!tab.seen.contains("state=other") && !tab.seen.contains("Submit code"));
    served.stop().unwrap_err();
}

#[test]
fn a_stop_ends_the_page_s_sign_in_before_it_starts_and_while_it_waits() {
    let kite = Kite::signed_out(CLAUDE_LINK);
    for typed in [None, Some("/stop\r"), Some("\x1b")] {
        let (served, mut tab) = kite.serve_to_the_page();
        tab.shows("Choose a provider");
        open_row(&mut tab, 1, LOGIN_CLAUDE);
        tab.shows("Sign in to Claude Code in your browser.");
        let Some(typed) = typed else {
            assert_eq!(served.stop().unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(!kite.opened("pid"), "no sign-in started");
            continue;
        };
        tab.write("\r");
        tab.shows("Submit code");
        tab.write(typed);
        if typed == "\x1b" {
            tab.shows("Choose a provider");
            kite.assert_sign_in_ended();
            tab.click(SETUP, START);
            tab.shows("Sign in to Claude Code in your browser.");
            tab.write("\r");
            tab.shows("Submit code");
            assert_eq!(served.stop().unwrap_err().kind(), io::ErrorKind::Interrupted);
        } else {
            served.end().unwrap();
        }
        kite.assert_sign_in_ended();
        kite.assert_ended(false);
    }
}

/// A running group with no terminal: its page signs in as at the start.
#[test]
fn a_running_group_with_no_terminal_opens_no_browser_for_its_page() {
    let kite = Kite::new();
    kite.open(GIT);
    kite.open(PAGE);
    let (served, mut tab) = kite.serve_to_the_page();
    until("the group runs", || kite.runs());
    let group = tab.shows("dock.line.ed");
    tab.event(serde_json::json!({ "ev": "send", "sf": group, "id": "dock.line.ed", "text": "/login openai" }));
    tab.shows("Then open the ChatGPT sign-in page.");
    assert!(!tab.seen.contains("Your browser opens"));
    served.stop().unwrap();
}

#[test]
fn a_person_who_exits_at_a_step_starts_from_the_first_one_again() {
    let kite = Kite::folder();
    let (served, mut tab) = kite.serve_to_the_page();
    choose_claude(&mut tab);
    tab.click(COMMIT, EXIT);
    served.end().unwrap();
    assert_eq!(tab.closed(), 4001, "the page says that the group ended");
    kite.assert_ended(false);

    let (served, mut tab) = kite.serve_to_the_page();
    assert_eq!(tab.shows(READY), SETUP);
    tab.click(SETUP, "main.setup.step.actions.tail.back");
    served.end().unwrap();
    assert_eq!(tab.closed(), 4001);
    kite.assert_ended(false);

    // a stop while the page shows a step
    let (served, mut tab) = kite.serve_to_the_page();
    tab.shows(READY);
    assert_eq!(served.stop().unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(tab.closed(), 4001);
    kite.assert_ended(false);
}

#[test]
fn a_page_that_comes_back_gets_the_same_step_and_answers_it() {
    let kite = Kite::folder();
    let (served, mut tab) = kite.serve_to_the_page();
    choose_claude(&mut tab);
    let (port, key) = (tab.port, tab.key);
    drop(tab);
    until("the page is gone", || kite.json("web")["connected"] == false);
    assert_eq!(kite.ask("status"), "error: This group is starting. Try again when it runs.");

    let mut tab = Tab::resume(port, key);
    assert_eq!(tab.shows("Create the first commit"), COMMIT);
    tab.click(COMMIT, CREATE);
    assert_eq!(tab.shows("field0"), "start.git-identity");
    assert_eq!(served.stop().unwrap_err().kind(), io::ErrorKind::Interrupted);
    kite.assert_ended(false);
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
    run: |app, _, _, _| {
        assert!(!app.unattended, "a sign-in can open a browser here");
        (app, Ok(()))
    },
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
        assert_eq!(terminate_action(), libc::SIG_DFL, "SIGTERM ends a group in a terminal at once");
        if headless {
            instance.stop().unwrap()
        } else {
            instance.wait().unwrap()
        };
        fs::remove_file(kite.paths.root.join("asked")).expect("the terminal's step ran");
    }
}

fn terminate_action() -> libc::sighandler_t {
    // SAFETY: zero is a valid initial value, and the call only reads the action.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(libc::SIGTERM, std::ptr::null(), &mut action), 0);
        action.sa_sigaction
    }
}

/// The program that starts collab can ignore SIGTERM for it.
#[test]
fn a_group_in_a_terminal_leaves_an_ignored_sigterm_ignored() {
    let kite = Kite::new();
    kite.open(GIT);
    kite.open(PAGE);
    // SAFETY: no thread of this process waits for the signal.
    unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    for (headless, attended) in [(true, true), (false, true), (false, false)] {
        let prepared = kite.prepared();
        let control = prepared.control();
        thread::scope(|scope| {
            if headless {
                scope.spawn(|| {
                    kite.wait_for_the_group();
                    control.stop();
                });
            }
            prepared.run_terminal(None, options(headless, attended), &TERMINAL).unwrap();
        });
        assert_eq!(terminate_action(), libc::SIG_IGN, "headless {headless}, attended {attended}");
        fs::remove_file(kite.paths.root.join("asked")).expect("the terminal's step ran");
    }
}

/// Not a test: `collab web serve` of the next one, which `/restart` starts again.
#[test]
#[ignore = "started by a_restart_with_no_terminal_keeps_the_port_and_the_page"]
fn restarting_program() {
    let kite = Kite::at(std::env::var_os("COLLAB_TEST_KITE").unwrap().into());
    if kite.opened("restarted") {
        kite.open("new-process");
    }
    let mut instance = kite.prepared().start_terminal(None, options(true, false), &NO_TERMINAL).unwrap();
    if !kite.opened("restarted") {
        until("the test wants the restart", || kite.opened("restart"));
        kite.open("restarted");
        instance.app().submit("/restart");
    }
    let Outcome { restart, web, .. } = instance.wait().unwrap();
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

    kite.open("restart");
    // The old process is gone by its mark, so what listens is the new one.
    until("the new process listens", || kite.opened("new-process") && ipc::has_listener(&kite.paths.sock).unwrap_or(false));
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
