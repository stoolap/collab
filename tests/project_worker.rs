#![cfg(unix)]

use std::fs;
use std::io::{Cursor, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::ipc::project::{Kind, Message, Parts, Queue, Reader, Record, SUPERVISOR_ARG, start};
use collab::platform::paths::Paths;
use collab::web::FileOperation;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new(existing: bool) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let paths = Paths::for_dir(&root).unwrap();
        let data = home.join("project").join(paths.data.file_name().unwrap());
        if existing {
            for args in [
                &["init", "-q"][..],
                &["config", "--local", "user.name", "Fixture"],
                &["config", "--local", "user.email", "test@example.invalid"],
                &["-c", "commit.gpgSign=false", "commit", "--allow-empty", "-qm", "Start"],
            ] {
                assert!(Command::new("git").args(args).current_dir(&root).env("GIT_CONFIG_NOSYSTEM", "1").env("HOME", &home).status().unwrap().success());
            }
            fs::create_dir_all(&data).unwrap();
            fs::write(data.join("members"), "alice").unwrap();
        }
        Self { _dir: dir, root, home, data }
    }

    fn command(&self) -> Command {
        self.command_at(std::path::Path::new(env!("CARGO_BIN_EXE_collab")))
    }

    fn command_at(&self, cli: &std::path::Path) -> Command {
        let mut command = Command::new(cli);
        command
            .current_dir(&self.root)
            .env("COLLAB_HOME", &self.home)
            .env("HOME", &self.home)
            .env("USER", "tester")
            .env("COLLAB_NO_UPDATE", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for name in ["COLLAB_MEMBER", "COLLAB_OPENAI_TOKEN", "COLLAB_OPENAI_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY"] {
            command.env_remove(name);
        }
        command
    }
}

struct Project {
    process: Child,
    owner: Option<ChildStdin>,
    queue: Queue,
    records: Receiver<Record>,
}

impl Project {
    fn start(fixture: &Fixture) -> Self {
        Self::start_with(fixture.command())
    }

    fn start_with(command: Command) -> Self {
        let (project, output) = Self::raw(command);
        let out = project.queue.clone();
        thread::spawn(move || out.write_to(output));
        project
    }

    fn raw(mut command: Command) -> (Self, UnixStream) {
        command.arg(SUPERVISOR_ARG).stdin(Stdio::piped());
        let (mut process, input, output) = start(&mut command, |cmd| cmd.spawn()).unwrap();
        let owner = process.stdin.take().unwrap();
        let queue = Queue::default();
        let (send, records) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = Reader::open(input).unwrap();
            while let Some(record) = reader.record().unwrap() {
                if send.send(record).is_err() {
                    break;
                }
            }
        });
        (Self { process, owner: Some(owner), queue, records }, output)
    }

    fn send(&self, kind: Kind, page: u64, body: Vec<u8>) {
        if kind == Kind::Input {
            self.queue.send_screen(kind, page, body, WAIT).unwrap();
        } else {
            self.queue.send(Record::new(kind, page, body)).unwrap();
        }
    }

    #[track_caller]
    fn until(&self, mut check: impl FnMut(&Record) -> bool) -> Record {
        let end = Instant::now() + WAIT;
        loop {
            // This panic names the caller's line.
            let Ok(next) = self.records.recv_timeout(end.saturating_duration_since(Instant::now())) else { panic!("the expected record did not come") };
            if check(&next) {
                return next;
            }
        }
    }

    fn attach(&self, page: u64) {
        self.send(Kind::Attach, page, Vec::new());
        self.send(Kind::Input, page, hello());
    }

    /// Attaches the page once the project runs. A slow start shows its own
    /// screen first, and that screen would take the one hello of `attach`.
    #[track_caller]
    fn attach_running(&self, page: u64) {
        self.until(|record| record.kind == Kind::Running);
        self.attach(page);
    }

    fn stop(&self) {
        self.send(Kind::Stop, 0, Vec::new());
    }

    fn enter(&self, page: u64, text: &str) {
        let frame = self.until(|record| {
            record.kind == Kind::Frame && record.page == page && record.body.starts_with(b"\x1b_tsp;f;") && contains(&record.body, "dock.line.ed")
        });
        let body = frame.body.strip_prefix(b"\x1b_tsp;f;").unwrap().strip_suffix(b"\x1b\\").unwrap();
        let frame: Value = serde_json::from_slice(body).unwrap();
        let event = json!({"ev":"send", "sf":frame["sf"], "id":"dock.line.ed", "text":text});
        self.send(Kind::Input, page, format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
    }

    fn outcome(&self) -> u8 {
        self.until(|record| record.kind == Kind::Outcome).body[0]
    }

    fn file(&self, slot: u8, operation: FileOperation, body: Vec<u8>) -> (String, Option<String>, Vec<u8>) {
        let head = serde_json::to_vec(&operation).unwrap();
        self.queue.send_file(Kind::Request, slot, Message { page: 1, request: 1, head, body }).unwrap();
        let mut parts = Parts::default();
        loop {
            let record = self.until(|record| record.kind == Kind::Reply);
            assert_eq!(record.slot, slot);
            if let Some(reply) = parts.push(record, 1 << 20).unwrap() {
                assert_eq!((reply.page, reply.request), (1, 1));
                let (status, _, version): (String, String, Option<String>) = serde_json::from_slice(&reply.head).unwrap();
                return (status, version, reply.body);
            }
        }
    }

    fn status(&mut self) -> ExitStatus {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < end, "desktop worker did not exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        self.queue.close();
        // The owner pipe closes before waiting, so the worker is cleaned up even after an assertion.
        self.owner.take();
        let _ = self.process.wait();
    }
}

/// A page's answer to the hello of one screen. A screen without it ends after a second.
fn hello() -> Vec<u8> {
    let hello = json!({"r":"hello", "v":1, "term":"collab-web", "apc":65536, "credits":64, "cols":120, "features":["dock", "styles", "scroll", "tray"]});
    format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes()
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

#[cfg(feature = "packaged-cli")]
#[test]
fn installation_waits_for_two_projects_and_the_packaged_terminal_cli() {
    use collab::platform::package::Package;

    let [first, second, terminal] = std::array::from_fn(|_| Fixture::new(false));
    let built = std::path::Path::new(env!("CARGO_BIN_EXE_collab"));
    // Isolate this package from nextest's other users of the Cargo binary.
    let install_dir = tempfile::tempdir_in(built.parent().unwrap()).unwrap();
    let cli = install_dir.path().join("collab");
    fs::hard_link(built, &cli).unwrap();
    let package = Package::at(&cli).unwrap();
    let command = |fixture: &Fixture| fixture.command_at(&cli);
    let mut first = Project::start_with(command(&first));
    let mut second = Project::start_with(command(&second));
    first.until(|record| record.kind == Kind::StartupPending);
    second.until(|record| record.kind == Kind::StartupPending);
    assert!(package.try_install().unwrap().is_none());
    first.stop();
    assert_eq!(first.outcome(), 0);
    assert!(first.status().success());
    assert!(package.try_install().unwrap().is_none());

    struct Serve(Child);
    impl Drop for Serve {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let socket = terminal.data.join("sock");
    let mut terminal = Serve(command(&terminal).arg("serve").spawn().unwrap());
    let deadline = Instant::now() + WAIT;
    while !socket.exists() {
        assert!(terminal.0.try_wait().unwrap().is_none() && Instant::now() < deadline, "the terminal CLI did not start");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(package.try_install().unwrap().is_none());
    second.stop();
    assert_eq!(second.outcome(), 0);
    assert!(second.status().success());
    assert!(package.try_install().unwrap().is_none());
    drop(terminal);

    let install = package.try_install().unwrap().unwrap();
    let denied = Command::new(&cli).env("HOME", install_dir.path()).arg("--version").output().unwrap();
    assert!(!denied.status.success());
    assert!(contains(&denied.stderr, "Collab is updating"));
    drop(install);
    assert!(Command::new(&cli).env("HOME", install_dir.path()).arg("--version").status().unwrap().success());
}

#[test]
fn version_mismatch_exits_before_opening_the_project() {
    let fixture = Fixture::new(false);
    let mut command = fixture.command();
    command.arg(SUPERVISOR_ARG).stdin(Stdio::piped()).stderr(Stdio::piped());
    let (mut child, input, mut output) = start(&mut command, |cmd| cmd.spawn()).unwrap();
    let _owner = child.stdin.take().unwrap();
    output.write_all(b"\0collab\n\x01?").unwrap();
    assert!(Reader::open(input).is_ok());
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(contains(&result.stderr, "Restart Collab"), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(!fixture.data.exists());
}

#[test]
fn startup_page_reloads_and_stop_cancels_it() {
    let fixture = Fixture::new(false);
    let mut child = Project::start(&fixture);
    assert!(child.until(|record| record.kind == Kind::StartupPending).body.is_empty());
    for page in [1, 2] {
        child.attach(page);
        child.until(|record| {
            assert_ne!(record.kind, Kind::StartupPending);
            record.kind == Kind::Frame && record.page == page && contains(&record.body, "collab.setup.title")
        });
    }
    child.stop();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
    assert!(!fixture.data.join("db").exists());
}

#[test]
fn project_child_draws_missing_git_before_first_commit() {
    let fixture = Fixture::new(true);
    let empty = fixture.home.join("empty-bin");
    fs::create_dir(&empty).unwrap();
    let mut command = fixture.command();
    command.env("PATH", empty);
    let mut child = Project::start_with(command);
    child.until(|record| record.kind == Kind::StartupPending);
    child.attach(1);
    let frame = child.until(|record| record.kind == Kind::Frame && record.page == 1 && contains(&record.body, "Git is not available."));
    assert!(contains(&frame.body, "start.first-commit"));
    for control in ["Check again", "Work in the shared directory", "Exit"] {
        assert!(contains(&frame.body, control), "missing {control}");
    }
    assert!(!contains(&frame.body, "Create the first commit"));
    child.stop();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
    assert!(!fixture.data.join("db").exists());
}

#[test]
fn an_existing_project_with_no_git_identity_waits_for_the_page() {
    let fixture = Fixture::new(true);
    for key in ["user.name", "user.email"] {
        assert!(Command::new("git").current_dir(&fixture.root).args(["config", "--local", "--unset", key]).status().unwrap().success());
    }
    let mut command = fixture.command();
    command.env("GIT_CONFIG_GLOBAL", fixture.home.join("gitconfig"));
    for key in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
        command.env_remove(key);
    }
    let mut child = Project::start_with(command);
    child.until(|record| {
        assert_ne!(record.kind, Kind::Running);
        record.kind == Kind::StartupPending
    });
    child.attach(1);
    child.until(|record| {
        assert_ne!(record.kind, Kind::Running);
        record.kind == Kind::Frame && record.page == 1 && contains(&record.body, "start.git-identity") && contains(&record.body, "all your repositories")
    });
    child.stop();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
    assert!(!fixture.data.join("db").exists());
    assert!(!fixture.home.join("gitconfig").exists());
}

#[test]
fn a_local_provider_failure_reaches_the_worker_status_without_its_detail() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    let fixture = Fixture::new(true);
    fs::write(fixture.data.join("models"), "alice openai/gpt-test -\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut command = fixture.command();
    command.env("COLLAB_OPENAI_URL", url).env("COLLAB_OPENAI_TOKEN", "fixture-token");
    let mut child = Project::start_with(command);
    child.attach_running(1);
    child.enter(1, "@alice start a test turn");

    let deadline = Instant::now() + WAIT;
    loop {
        let (stream, _) = loop {
            match listener.accept() {
                Ok(client) => break client,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("the fake provider did not get its request: {error}"),
            }
        };
        // On macOS the stream takes this setting from its listener.
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream.set_write_timeout(Some(WAIT)).unwrap();
        let mut request = BufReader::new(stream);
        let mut first = String::new();
        request.read_line(&mut first).unwrap();
        let mut size = 0;
        loop {
            let mut line = String::new();
            assert_ne!(request.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                size = value.trim().parse::<u64>().unwrap();
            }
        }
        std::io::copy(&mut std::io::Read::take(&mut request, size), &mut std::io::sink()).unwrap();
        let turn = first.starts_with("POST /v1/responses ");
        let (content_type, body) = if turn {
            (
                "text/event-stream",
                "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"invalid_prompt\",\"message\":\"fixture private detail\"}}}\n\n",
            )
        } else {
            assert!(first.starts_with("GET /v1/models "), "{first}");
            (
                "application/json",
                r#"{"models":[{"slug":"gpt-test","display_name":"Test model","visibility":"list","context_window":123456,"shell_type":"shell_command"}]}"#,
            )
        };
        write!(request.get_mut(), "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
            .unwrap();
        if turn {
            break;
        }
    }
    let failure =
        child.until(|record| record.kind == Kind::Status && !serde_json::from_slice::<collab::app::ProjectStatus>(&record.body).unwrap().failures.is_empty());
    let failure: Value = serde_json::from_slice(&failure.body).unwrap();
    let member = &failure["failures"][0];
    assert_eq!(member, &json!({"serial": member["serial"].as_u64().unwrap(), "member": "alice"}));
    assert!(!failure.to_string().contains("fixture private detail"));
    child.stop();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
}

#[test]
fn running_project_answers_files_and_stops_cleanly() {
    let fixture = Fixture::new(true);
    fs::write(fixture.root.join("note.txt"), "fixture body").unwrap();
    let mut child = Project::start(&fixture);
    child.attach_running(1);
    let initial = child.until(|record| record.kind == Kind::Status);
    let status: collab::app::ProjectStatus = serde_json::from_slice(&initial.body).unwrap();
    assert!(status.waiting.is_empty());
    let wire = |value: Value| serde_json::to_vec(&value).unwrap();
    let (status, version, body) = child.file(0, FileOperation::Read, wire(json!({"path":"note.txt"})));
    assert_eq!(status, "200 OK");
    assert_eq!(body, b"fixture body");
    let (status, _, body) = child.file(1, FileOperation::List, wire(json!({"path":""})));
    assert_eq!(status, "200 OK");
    assert!(contains(&body, "note.txt"));
    let (status, _, _) = child.file(2, FileOperation::Save, wire(json!({"path":"note.txt", "base":version.unwrap(), "text":"changed"})));
    assert_eq!(status, "200 OK");
    assert_eq!(fs::read(fixture.root.join("note.txt")).unwrap(), b"changed");
    let (status, _, body) = child.file(3, FileOperation::Upload, b"\x89PNG\r\n\x1a\n".to_vec());
    assert_eq!(status, "201 Created");
    assert!(contains(&body, "image.png"));
    child.stop();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
    let mut reopened = Project::start(&fixture);
    reopened.until(|record| record.kind == Kind::Running);
    reopened.stop();
    assert_eq!(reopened.outcome(), 0);
    assert!(reopened.status().success());
}

fn encode(queue: Queue) -> Cursor<Vec<u8>> {
    queue.finish();
    let mut bytes = Vec::new();
    queue.write_to(&mut bytes).unwrap();
    Cursor::new(bytes)
}

fn without_hello(bytes: &mut Cursor<Vec<u8>>) -> &[u8] {
    Reader::open(&mut *bytes).unwrap();
    &bytes.get_ref()[bytes.position() as usize..]
}

#[test]
fn the_worker_discards_the_tail_of_a_canceled_upload_and_reuses_the_slot() {
    let fixture = Fixture::new(true);
    let (mut child, mut output) = Project::raw(fixture.command());
    output.write_all(encode(Queue::default()).get_ref()).unwrap();
    child.until(|record| record.kind == Kind::Running);
    let page = Queue::default();
    page.send(Record::new(Kind::Attach, 1, Vec::new())).unwrap();
    page.send_screen(Kind::Input, 1, hello(), WAIT).unwrap();
    output.write_all(without_hello(&mut encode(page))).unwrap();

    let upload = |request| {
        let queue = Queue::default();
        let head = serde_json::to_vec(&FileOperation::Upload).unwrap();
        queue.send_file(Kind::Request, 3, Message { page: 1, request, head, body: b"\x89PNG\r\n\x1a\n".to_vec() }).unwrap();
        encode(queue)
    };
    let mut old = upload(1);
    // Identify the first record's end with the production reader. Send only
    // its header part, then a cancel and then the late body part.
    Reader::open(&mut old).unwrap();
    let start = old.position() as usize;
    old.set_position(0);
    assert_eq!(Reader::open(&mut old).unwrap().record().unwrap().unwrap().kind, Kind::Request);
    let split = old.position() as usize;
    output.write_all(&old.get_ref()[start..split]).unwrap();
    let cancel = Queue::default();
    cancel.cancel_file(3, 1, 1).unwrap();
    output.write_all(without_hello(&mut encode(cancel))).unwrap();
    output.write_all(&old.get_ref()[split..]).unwrap();
    // Do not let the replacement request erase evidence of a late reply.
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match child.records.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(record) => assert_ne!(record.kind, Kind::Reply),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(error) => panic!("{error}"),
        }
    }
    output.write_all(without_hello(&mut upload(2))).unwrap();

    let mut parts = Parts::default();
    loop {
        let record = child.until(|record| record.kind == Kind::Reply);
        assert_eq!((record.slot, record.page, record.request), (3, 1, 2));
        if let Some(reply) = parts.push(record, 1 << 20).unwrap() {
            assert!(contains(&reply.head, "201 Created"));
            break;
        }
    }
    assert_eq!(fs::read_dir(fixture.data.join("attachments")).unwrap().count(), 1);
    let stop = Queue::default();
    stop.send(Record::new(Kind::Stop, 0, Vec::new())).unwrap();
    output.write_all(without_hello(&mut encode(stop))).unwrap();
    assert_eq!(child.outcome(), 0);
    assert!(child.status().success());
}

#[test]
fn restart_is_reported_only_after_the_worker_releases_its_project() {
    let fixture = Fixture::new(true);
    let mut child = Project::start(&fixture);
    child.attach_running(1);
    child.enter(1, "/restart");
    assert_eq!(child.outcome(), 1);
    assert!(child.status().success());
    let mut reopened = Project::start(&fixture);
    reopened.until(|record| record.kind == Kind::Running);
    reopened.stop();
    assert_eq!(reopened.outcome(), 0);
    assert!(reopened.status().success());
}

#[test]
fn killing_the_supervisor_releases_a_and_leaves_b_running() {
    let a = Fixture::new(true);
    let b = Fixture::new(true);
    let mut child_a = Project::start(&a);
    let mut child_b = Project::start(&b);
    child_a.until(|record| record.kind == Kind::Running);
    child_b.until(|record| record.kind == Kind::Running);
    child_a.process.kill().unwrap();
    assert!(!child_a.status().success());
    let end = Instant::now() + WAIT;
    loop {
        match child_a.records.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(record) => assert_ne!(record.kind, Kind::Outcome),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(error) => panic!("{error}"),
        }
    }
    let mut reopened = Project::start(&a);
    reopened.until(|record| record.kind == Kind::Running);
    assert!(child_b.process.try_wait().unwrap().is_none());
    for child in [&mut reopened, &mut child_b] {
        child.stop();
        assert_eq!(child.outcome(), 0);
        assert!(child.status().success());
    }
}
