//! The start screens on an attached page, up to the group screen.

use super::*;
use crate::app::{Control, Instance, InstanceScreen, Options, Paths, TrustReview, nocommit, setup, trust};
use std::{cell::RefCell, fs, process::Command};

const CREATE: &str = "main.setup.step.actions.create";
const TRUST: &str = "main.setup.step.actions.trust";
const DETAILS: &str = "main.setup.step.actions.tail.details";

/// A page that answers each `hello`, as the web client does.
struct Page {
    input: mpsc::Sender<Option<Vec<u8>>>,
    output: Receiver<Vec<u8>>,
    started: Instant,
    steps: RefCell<Vec<String>>,
    last: RefCell<String>,
}

impl Page {
    fn new() -> (Self, Memory, Wake) {
        let (tab, terminal, wake) = Tab::new("collab-web", 8, 100);
        let Tab { input, output } = tab;
        // `Tab` greets first; this page only answers.
        assert!(terminal.input.try_recv().is_ok());
        (Self { input, output, started: Instant::now(), steps: RefCell::default(), last: RefCell::new("no packet".into()) }, terminal, wake)
    }

    fn open(inbox: &WebScreenInbox) -> Self {
        let (page, terminal, wake) = Self::new();
        assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
        page
    }

    fn attach(control: &Control) -> Self {
        let (page, terminal, wake) = Self::new();
        assert!(control.attach(Box::new(terminal), wake));
        page
    }

    fn event(&self, value: Value) {
        // a replaced page may have no reader any more
        let _ = self.input.send(Some(format!("\x1b_tsp;e;{value}\x1b\\").into_bytes()));
    }

    fn ack(&self, frame: &Value) {
        self.event(json!({"ev":"ack","sf":frame["sf"],"s":frame["s"]}));
    }

    fn click(&self, frame: &Value, id: &str) {
        self.event(json!({"ev":"action","sf":frame["sf"],"id":id,"act":"click"}));
    }

    fn mark(&self, step: &str) {
        self.steps.borrow_mut().push(format!("{step} at {:.3}s", self.started.elapsed().as_secs_f64()));
    }

    /// The next frame that shows `text`.
    #[track_caller]
    fn frame_with(&self, text: &str) -> Value {
        self.frame_within(text, 5 * WAIT).unwrap_or_else(|error| panic!("{error}"))
    }

    fn frame_within(&self, text: &str, wait: Duration) -> Result<Value, String> {
        let until = Instant::now() + wait;
        loop {
            let bytes = self
                .output
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .map_err(|e| format!("{e}: no frame with {text}; startup: {}; last: {}", self.steps.borrow().join(", "), self.last.borrow()))?;
            let packet = String::from_utf8_lossy(&bytes);
            let at = self.started.elapsed().as_secs_f64();
            if packet.starts_with("\x1b_tsp;q;") {
                self.mark("hello query");
                let hello = json!({"r":"hello","v":1,"term":"collab-web","apc":65536,"credits":8,"cols":100,"features":["send","edit"]});
                self.input.send(Some(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())).unwrap();
            }
            if let Some(frame) = packet.strip_prefix("\x1b_tsp;f;") {
                let value = frame.strip_suffix("\x1b\\").and_then(|json| serde_json::from_str::<Value>(json).ok());
                let surface = value.as_ref().and_then(|frame| frame["sf"].as_str()).unwrap_or("unknown surface");
                self.last.replace(format!("frame for {surface} at {at:.3}s"));
                if frame.contains(text) {
                    return Ok(value.expect("valid frame"));
                }
            } else {
                let kind = match packet.as_bytes() {
                    [b'\x1b', b'_', b't', b's', b'p', b';', kind @ b'a'..=b'z', b';', ..] => char::from(*kind).to_string(),
                    _ => String::from("non-TSP"),
                };
                self.last.replace(format!("packet {kind} at {at:.3}s"));
            }
        }
    }
}

fn paths() -> (tempfile::TempDir, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = crate::platform::paths::canonical(&root).unwrap();
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(root, tmp.path().join("sock")) };
    fs::create_dir(&paths.data).unwrap();
    for args in
        [&["init", "-q"][..], &["config", "user.name", "Test"], &["config", "user.email", "test@example.invalid"], &["config", "commit.gpgSign", "false"]]
    {
        assert!(Command::new("git").current_dir(&paths.root).args(args).status().unwrap().success());
    }
    launch(&paths, "first");
    (tmp, paths)
}

/// A launch file, which needs trust.
fn launch(paths: &Paths, server: &str) {
    fs::write(paths.root.join(".mcp.json"), json!({"mcpServers":{server:{"command":server}}}).to_string()).unwrap();
}

fn has_commit(paths: &Paths) -> bool {
    Command::new("git").current_dir(&paths.root).args(["rev-parse", "--verify", "-q", "HEAD"]).output().unwrap().status.success()
}

/// Run a step on a thread of its own, as the project's runtime does.
fn step<T: Send + 'static>(
    inbox: &WebScreenInbox,
    id: &'static str,
    run: impl FnOnce(StartScreen<'_>) -> io::Result<T> + Send + 'static,
) -> (Arc<AtomicBool>, thread::JoinHandle<io::Result<T>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (inbox, stopped) = (inbox.clone(), stop.clone());
    (stop, thread::spawn(move || run(StartScreen::page(&inbox, &stopped, "collab", id))))
}

fn trust_step(inbox: &WebScreenInbox, paths: &Paths) -> (Arc<AtomicBool>, thread::JoinHandle<io::Result<bool>>) {
    let (paths, review) = (paths.clone(), TrustReview::needed(paths).unwrap());
    step(inbox, "start.trust", move |screen| trust::show(&paths, review, screen))
}

fn prepared(paths: &Paths) -> crate::app::Prepared {
    let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
    // the setup reads this machine's sign-ins: `setup` has its own test
    Instance::prepare(paths.clone(), vec!["ann".into()], opts, false)
}

struct Running {
    control: Control,
    worker: Option<thread::JoinHandle<io::Result<bool>>>,
}

impl Running {
    fn start(prepared: crate::app::Prepared) -> Self {
        let control = prepared.control();
        let worker = thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || prepared.start(InstanceScreen::Page).and_then(Instance::wait).map(|outcome| outcome.restart))
            .unwrap();
        Self { control, worker: Some(worker) }
    }

    fn finish(&mut self) -> Result<io::Result<bool>, &'static str> {
        self.control.stop();
        let worker = self.worker.take().unwrap();
        let until = Instant::now() + 5 * WAIT;
        while !worker.is_finished() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the group did not stop");
            }
            thread::sleep(left.min(Duration::from_millis(10)));
        }
        worker.join().map_err(|_| "the group thread panicked")
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.worker.is_some() {
            match self.finish() {
                Ok(Ok(_)) => {}
                Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {}
                Ok(Err(error)) => eprintln!("group cleanup: {error}"),
                Err(error) => eprintln!("group cleanup: {error}"),
            }
        }
    }
}

#[test]
fn one_page_answers_each_step_and_goes_on_to_the_group() {
    let (_tmp, paths) = paths();
    let prepared = prepared(&paths);
    let started = Instant::now();
    let mut running = Running::start(prepared);
    let mut page = Page::attach(&running.control);
    page.started = started;
    page.mark("spawned and attached page");
    let commit = page.frame_with(CREATE);
    page.mark("first commit frame");
    assert_eq!(commit["sf"], "start.first-commit");
    page.ack(&commit);
    page.click(&commit, CREATE);
    page.mark("clicked create commit");
    let trust = page.frame_with(TRUST);
    page.mark("trust frame");
    assert_eq!(trust["sf"], "start.trust");
    assert!(has_commit(&paths));
    assert!(trust["ops"].to_string().contains(&json!(paths.root).to_string()), "the page names the project");
    page.ack(&trust);
    page.click(&trust, TRUST);
    page.mark("clicked trust");
    page.frame_with("dock.line");
    assert!(TrustReview::needed(&paths).is_none());
    assert!(!running.finish().unwrap().unwrap());
}

#[test]
fn a_startup_timeout_reports_progress_and_the_group_stops() {
    let (_tmp, paths) = paths();
    let mut running = Running::start(prepared(&paths));
    let page = Page::attach(&running.control);
    page.mark("attached page");
    assert_eq!(page.frame_with(CREATE)["sf"], "start.first-commit");
    page.mark("first commit frame");
    let error = page.frame_within("dock.line", Duration::ZERO).unwrap_err();
    assert!(error.contains("no frame with dock.line; startup: attached page at "), "{error}");
    assert!(error.contains("hello query at ") && error.contains("first commit frame at ") && error.contains("; last: "), "{error}");
    assert_eq!(running.finish().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn a_startup_timeout_names_the_last_surface_without_its_contents() {
    let (page, mut terminal, _) = Page::new();
    terminal.write(b"\x1b_tsp;f;{\"sf\":\"start.trust\",\"ops\":[\"fixture text\"]}\x1b\\").unwrap();
    let error = page.frame_within("dock.line", Duration::ZERO).unwrap_err();
    assert!(error.contains("last: frame for start.trust at "), "{error}");
    assert!(!error.contains("fixture text"), "{error}");
}

#[test]
fn a_first_commit_waits_for_git_identity_from_the_page() {
    let (_tmp, paths) = paths();
    // SAFETY: Nextest runs this fixture in its own process. Save can only
    // write this test profile, never the person's Git configuration.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", paths.data.join("gitconfig"));
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for key in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
            std::env::remove_var(key);
        }
    }
    for key in ["user.name", "user.email"] {
        assert!(Command::new("git").current_dir(&paths.root).args(["config", "--unset", key]).status().unwrap().success());
    }
    let prepared = prepared(&paths);
    let control = prepared.control();
    let running = thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || prepared.start(InstanceScreen::Page).and_then(Instance::wait).map(|outcome| outcome.restart))
        .unwrap();
    let page = Page::attach(&control);
    let commit = page.frame_with(CREATE);
    page.ack(&commit);
    page.click(&commit, CREATE);
    let identity = page.frame_with("main.setup.step.actions.confirm");
    assert_eq!(identity["sf"], "start.git-identity");
    assert!(!has_commit(&paths));
    page.ack(&identity);
    for (i, text) in ["Page Person", "page@example.invalid"].into_iter().enumerate() {
        let id = format!("main.setup.step.field{i}.input");
        page.event(json!({"ev":"focus","sf":identity["sf"],"id":id}));
        page.event(json!({"ev":"edit","sf":identity["sf"],"id":id,"from":0,"to":0,"text":text,"cursor":text.len(),"len":0}));
        page.ack(&page.frame_with(text));
    }
    page.click(&identity, "main.setup.step.actions.confirm");
    page.frame_with(TRUST);
    assert!(has_commit(&paths));
    let log = Command::new("git").current_dir(&paths.root).args(["log", "-1", "--format=%an <%ae>"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "Page Person <page@example.invalid>");
    control.stop();
    assert_eq!(running.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn a_stop_ends_a_step_that_waits_with_and_without_a_page() {
    for attached in [false, true] {
        let (_tmp, paths) = paths();
        let prepared = prepared(&paths);
        let control = prepared.control();
        let running = thread::spawn(move || prepared.start(InstanceScreen::Page).err().map(|error| error.kind()));
        let page = attached.then(|| Page::attach(&control));
        if let Some(page) = &page {
            page.ack(&page.frame_with(CREATE));
        }
        control.stop();
        assert_eq!(running.join().unwrap(), Some(io::ErrorKind::Interrupted), "attached: {attached}");
        assert!(!has_commit(&paths));
    }
}

#[test]
fn a_reload_draws_the_first_commit_whole_and_the_old_page_answers_nothing() {
    let (_tmp, paths) = paths();
    let inbox = WebScreenInbox::default();
    let at = paths.clone();
    let (stop, running) = step(&inbox, "start.first-commit", move |screen| {
        nocommit::show(&at, nocommit::Missing::Commit, nocommit::CommitMode::AskWithoutIdentity, screen).map(|next| next == nocommit::Next::Go)
    });
    let old = Page::open(&inbox);
    let first = old.frame_with(CREATE);
    old.ack(&first);
    let new = Page::open(&inbox);
    old.ack(&first);
    old.click(&first, CREATE);
    let again = new.frame_with(CREATE);
    assert_eq!((&again["sf"], &again["ops"]), (&first["sf"], &first["ops"]), "the new page gets the whole step");
    // an answer sent before the page showed the step counts for nothing
    new.click(&again, CREATE);
    old.click(&first, CREATE);
    thread::sleep(Duration::from_millis(300));
    assert!(!running.is_finished() && !has_commit(&paths));
    new.ack(&again);
    new.click(&again, CREATE);
    assert!(running.join().unwrap().unwrap());
    assert!(has_commit(&paths) && !stop.load(Ordering::Relaxed));
}

#[test]
fn a_git_failure_opens_with_g_and_closes_with_the_message_button() {
    let (_tmp, paths) = paths();
    let bad_value = "not-a-boolean-fixture";
    assert!(Command::new("git").current_dir(&paths.root).args(["config", "commit.gpgSign", bad_value]).status().unwrap().success());
    let inbox = WebScreenInbox::default();
    let at = paths.clone();
    let (_stop, running) =
        step(&inbox, "start.first-commit", move |screen| nocommit::show(&at, nocommit::Missing::Commit, nocommit::CommitMode::AskWithoutIdentity, screen));
    let page = Page::open(&inbox);
    let offer = page.frame_with(CREATE);
    page.ack(&offer);
    page.click(&offer, CREATE);
    let folded = page.frame_with("Show Git's message");
    assert!(!folded.to_string().contains(bad_value));
    page.ack(&folded);
    page.input.send(Some(b"g".to_vec())).unwrap();
    let open = page.frame_with(bad_value);
    assert!(open.to_string().contains("Hide Git's message"));
    page.ack(&open);
    page.click(&open, "main.setup.step.notice.fold.git-message");
    let folded = page.frame_with("Show Git's message");
    assert!(!folded.to_string().contains(bad_value));
    page.ack(&folded);
    page.click(&folded, "main.setup.step.actions.tail.exit");
    assert_eq!(running.join().unwrap().unwrap(), nocommit::Next::Exit);
    assert!(!has_commit(&paths));
}

#[test]
fn a_reload_keeps_the_open_details_and_trust_covers_only_the_shown_review() {
    let (_tmp, paths) = paths();
    let inbox = WebScreenInbox::default();
    let (_stop, running) = trust_step(&inbox, &paths);
    let old = Page::open(&inbox);
    let shown = old.frame_with(TRUST);
    old.ack(&shown);
    old.click(&shown, DETAILS);
    old.frame_with("MCP first: first");
    let new = Page::open(&inbox);
    let again = new.frame_with("MCP first: first");
    // the file changes after the person sees it
    launch(&paths, "second");
    old.click(&shown, TRUST);
    new.ack(&again);
    new.click(&again, TRUST);
    assert!(running.join().unwrap().unwrap());
    let next = TrustReview::needed(&paths).expect("the changed file needs its own answer");
    // a click that names the earlier step's surface does not answer the next one
    let (stop, running) = step(&inbox, "start.next", {
        let paths = paths.clone();
        move |screen| trust::show(&paths, next, screen)
    });
    let frame = new.frame_with(TRUST);
    new.ack(&frame);
    new.click(&again, TRUST);
    thread::sleep(Duration::from_millis(300));
    assert!(!running.is_finished());
    stop.store(true, Ordering::Release);
    assert_eq!(running.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(TrustReview::needed(&paths).is_some());
}

#[test]
fn a_page_that_leaves_keeps_the_step_for_the_next_one() {
    let (_tmp, paths) = paths();
    let inbox = WebScreenInbox::default();
    let (_stop, running) = trust_step(&inbox, &paths);
    let page = Page::open(&inbox);
    page.ack(&page.frame_with(TRUST));
    drop(page);
    thread::sleep(Duration::from_millis(300));
    assert!(!running.is_finished());
    let page = Page::open(&inbox);
    let frame = page.frame_with(TRUST);
    page.ack(&frame);
    page.click(&frame, "main.setup.step.actions.tail.exit");
    assert!(!running.join().unwrap().unwrap());
    assert!(TrustReview::needed(&paths).is_some());
}

/// These screens have fields too: the page draws a key before its frame, and
/// no frame shows the key without its number.
#[test]
fn a_step_confirms_the_pages_input_with_its_number() {
    let (_tmp, paths) = paths();
    let inbox = WebScreenInbox::default();
    let (stop, running) = trust_step(&inbox, &paths);
    let page = Page::open(&inbox);
    let shown = page.frame_with(TRUST);
    assert_eq!(shown["ops"][0][4]["p"]["typed"], 0, "{shown}");
    page.ack(&shown);
    page.event(json!({"ev":"typing"}));
    page.click(&shown, DETAILS);
    thread::sleep(Duration::from_millis(300));
    while let Ok(bytes) = page.output.try_recv() {
        assert!(!String::from_utf8_lossy(&bytes).contains("MCP first: first"), "the input's frame waits for its number");
    }
    page.event(json!({"ev":"typed","n":1}));
    assert!(page.frame_with("MCP first: first").to_string().contains(r#""typed":1"#));
    stop.store(true, Ordering::Release);
    assert_eq!(running.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn a_reload_draws_the_setup_whole_and_a_stop_ends_it() {
    let inbox = WebScreenInbox::default();
    let (stop, running) = step(&inbox, "start.setup", setup::show_offline);
    let old = Page::open(&inbox);
    let first = old.frame_with("main.setup.step.rows");
    old.ack(&first);
    let new = Page::open(&inbox);
    let again = new.frame_with("main.setup.step.rows");
    assert_eq!((&again["sf"], &again["ops"]), (&first["sf"], &first["ops"]));
    old.click(&first, "main.setup.step.actions.tail.back");
    new.ack(&again);
    thread::sleep(Duration::from_millis(300));
    assert!(!running.is_finished());
    stop.store(true, Ordering::Release);
    assert_eq!(running.join().unwrap().err().unwrap().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn setup_on_a_page_selects_a_route_then_runs_its_main_action() {
    let inbox = WebScreenInbox::default();
    let (_stop, running) = step(&inbox, "start.setup", setup::show_offline);
    let page = Page::open(&inbox);
    let first = page.frame_with("main.setup.step.rows");
    assert_eq!(first["sf"], "start.setup");
    page.ack(&first);
    page.input.send(Some(b"c".to_vec())).unwrap();
    let selected = page.frame_with("Install Claude Code");
    page.ack(&selected);
    page.input.send(Some(b"\x1b[B".to_vec())).unwrap();
    let selected = page.frame_with("Sign in to OpenAI");
    page.ack(&selected);
    // The initial Enter guard has time to expire even on a fast runner.
    thread::sleep(crate::app::setup::GUARD);
    page.click(&selected, "main.setup.step.actions.main");
    let sign_in = page.frame_with("Sign in with ChatGPT");
    page.ack(&sign_in);
    page.input.send(Some(b"\x1b[27u".to_vec())).unwrap();
    let back = page.frame_with("Sign in to OpenAI");
    page.ack(&back);
    page.input.send(Some(b"\x1b[27u".to_vec())).unwrap();
    assert!(matches!(running.join().unwrap().unwrap(), setup::Start::Exit));
}
