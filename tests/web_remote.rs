//! `collab web remote` as Collab Desktop starts it over SSH, with groups
//! that answer as the group's socket does.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use collab::platform::paths::Paths;
use serde_json::{Value, json};

#[path = "web_remote/start.rs"]
mod start;

struct Remote {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Remote {
    fn start(home: &Path) -> Self {
        Self::with_container(home, None)
    }

    fn with_container(home: &Path, container: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_collab"));
        if let Some(value) = container {
            command.env("COLLAB_CONTAINER", value);
        } else {
            command.env_remove("COLLAB_CONTAINER");
        }
        Self::launch(command.env("COLLAB_HOME", home).env_remove("COLLAB_MEMBER"))
    }

    fn launch(command: &mut Command) -> Self {
        let mut child = command.args(["web", "remote"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (input, output) = (child.stdin.take(), BufReader::new(child.stdout.take().unwrap()));
        let mut remote = Self { child, input, output };
        assert_eq!(remote.read(), json!({ "v": 1, "collab": env!("CARGO_PKG_VERSION") }));
        remote
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn send(&mut self, line: &str) {
        // One write: a line over the cap ends the server before a second one.
        self.input.as_mut().unwrap().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn ask(&mut self, request: Value) -> Value {
        self.send(&request.to_string());
        self.read()
    }

    fn listen(&mut self, folder: &Folder) -> String {
        self.ask(json!({ "v": 1, "do": "listen", "name": folder.name }))["proof"].as_str().unwrap().to_owned()
    }

    fn groups(&mut self) -> Value {
        self.ask(json!({ "v": 1, "do": "groups" }))
    }

    fn open(&mut self, id: &Value) -> Value {
        self.ask(json!({ "v": 1, "do": "open", "id": id }))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Folder {
    name: String,
    path: PathBuf,
}

impl Folder {
    fn new() -> Self {
        let id = tempfile::tempdir().unwrap();
        let random = id.path().as_os_str().as_encoded_bytes().iter().rev().take(6);
        let name = format!("{:0>32}", random.map(|byte| format!("{byte:02x}")).collect::<String>());
        let path = format!("/tmp/collab-{name}").into();
        Self { name, path }
    }

    fn connect(&self) -> UnixStream {
        let stream = UnixStream::connect(self.path.join("s")).unwrap();
        limited(stream.set_read_timeout(Some(Duration::from_secs(5))));
        stream
    }

    fn first(&self) -> String {
        read_all(self.connect())
    }

    /// The process that removes the folder is the last one that names it.
    fn assert_gone(&self) {
        let end = Instant::now() + Duration::from_secs(5);
        let left = || {
            let processes = Command::new("ps").args(["-axww", "-o", "args="]).output().unwrap();
            self.path.exists() || String::from_utf8_lossy(&processes.stdout).contains(&self.name)
        };
        while left() {
            assert!(Instant::now() < end, "{} is left", self.path.display());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// macOS refuses a read limit after the relay closed its side. A read from such a stream does not wait.
fn limited(set: std::io::Result<()>) {
    if let Err(error) = set {
        assert!(cfg!(target_os = "macos") && error.kind() == std::io::ErrorKind::InvalidInput, "{error}");
    }
}

fn read_all(mut stream: impl Read) -> String {
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

fn error(answer: &Value) -> &str {
    answer["error"].as_str().unwrap_or_else(|| panic!("{answer}"))
}

/// A folder where a group ran. nextest runs each test in its own process.
fn group(home: &Path, name: &str) -> Paths {
    // SAFETY: the test starts no thread before its last call.
    unsafe { std::env::set_var("COLLAB_HOME", home) };
    let root = home.join("projects").join(name);
    std::fs::create_dir_all(&root).unwrap();
    let paths = Paths::for_dir(&root).unwrap();
    paths.make_data().unwrap();
    std::fs::write(paths.data.join("root"), format!("{}\n", paths.root.display())).unwrap();
    paths
}

/// Answers each command on the group's socket; None keeps the caller waiting.
fn serve(paths: &Paths, answer: impl Fn(&str) -> Option<String> + Send + 'static) {
    let listener = UnixListener::bind(&paths.sock).unwrap();
    std::thread::spawn(move || {
        let mut waiting = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            // `running` only connects
            let Some(command) = line.split(' ').nth(2) else { continue };
            match answer(command) {
                Some(answer) => stream.write_all(answer.as_bytes()).unwrap(),
                None => waiting.push(stream),
            }
        }
    });
}

const OPEN: &str = r#"{"web":true,"connected":false}"#;

#[test]
fn the_list_reads_only_and_open_relays_to_the_picked_group() {
    let home = tempfile::tempdir().unwrap();
    let (first, second, silent) = (group(home.path(), "first"), group(home.path(), "second"), group(home.path(), "silent"));
    group(home.path(), "stopped");
    let page = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = page.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in page.incoming() {
            let mut stream = stream.unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            write!(stream, "page got {text}").unwrap();
        }
    });
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let commands = asked.clone();
    serve(&first, move |command| {
        let mut commands = commands.lock().unwrap();
        commands.push(command.to_owned());
        let codes = commands.iter().filter(|command| *command == "pair").count();
        Some(if command == "pair" { json!({ "code": format!("00000{codes}"), "port": port }).to_string() } else { OPEN.into() })
    });
    serve(&second, |_| Some("error: no command \"web\"".into()));
    serve(&silent, |_| None);

    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    let list = remote.groups();
    let rows = list["groups"].as_array().unwrap();
    assert_eq!((rows.len(), &list["more"]), (2, &json!(0)), "a stopped group and one that does not answer are left out: {list}");
    let id = rows[0]["id"].clone();
    assert_eq!(rows[0], json!({ "id": id, "folder": first.root, "web": true, "connected": false, "why": null }));
    assert!(rows[1]["web"] == false && rows[1]["why"].as_str().unwrap().contains("older Collab"));
    assert_eq!(*asked.lock().unwrap(), ["web"], "the list asks for no code");

    assert_eq!(error(&remote.open(&id)), "open", "no socket yet");
    let proof = remote.listen(&folder);
    assert_eq!(proof.len(), 32);
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder.path), 0o700);
    assert_eq!(folder.first(), proof);
    assert_eq!(folder.first(), "", "a connection before open gets nothing");
    assert_eq!(error(&remote.ask(json!({ "v": 1, "do": "listen", "name": Folder::new().name }))), "listen");

    for bad in ["../../x", "", "0123456789ABCDEF"] {
        assert_eq!(error(&remote.open(&json!(bad))), "request");
    }
    assert_eq!(error(&remote.open(&json!("0123456789abcdef"))), "open", "not in the list");
    assert_eq!(remote.open(&id), json!({ "code": "000001" }));
    let mut stream = folder.connect();
    stream.write_all(b"hello").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    assert_eq!(read_all(stream), "page got hello");

    assert_eq!(remote.open(&id), json!({ "code": "000002" }), "again: a new code");
    let other = rows[1]["id"].clone();
    assert_eq!(error(&remote.open(&other)), "open", "one group for each connection");

    drop(remote.input.take());
    assert!(remote.child.wait().unwrap().success());
    folder.assert_gone();
}

#[test]
fn a_bad_request_gets_its_error_and_a_folder_that_exists_is_not_used() {
    let home = tempfile::tempdir().unwrap();
    let mut remote = Remote::start(home.path());
    for bad in ["", "{", "[]", r#"{"v":"1","do":"groups"}"#, r#"{"v":1}"#, r#"{"v":1,"do":"shell"}"#] {
        remote.send(bad);
        assert_eq!(error(&remote.read()), "request", "{bad}");
    }
    let old = remote.ask(json!({ "v": 2, "do": "something new", "more": [1] }));
    assert!(error(&old) == "version" && old["text"].as_str().unwrap().contains(env!("CARGO_PKG_VERSION")));
    for name in ["", "x", "../../../../../../tmp/0123456789", "0123456789ABCDEF0123456789ABCDEF"] {
        assert_eq!(error(&remote.ask(json!({ "v": 1, "do": "listen", "name": name }))), "request", "{name}");
    }

    let folder = Folder::new();
    std::fs::create_dir(&folder.path).unwrap();
    let before = folder.path.metadata().unwrap().ino();
    assert_eq!(error(&remote.ask(json!({ "v": 1, "do": "listen", "name": folder.name }))), "listen");
    assert_eq!(folder.path.metadata().unwrap().ino(), before);
    std::fs::remove_dir(&folder.path).unwrap();
    assert_eq!(remote.groups(), json!({ "groups": [], "more": 0 }));

    remote.send(&"x".repeat(5000));
    assert_eq!(error(&remote.read()), "request");
    assert!(remote.child.wait().unwrap().success(), "a line over the cap ends it");
}

fn tcp_listen(port: u16) -> Value {
    json!({ "v": 1, "do": "listen", "port": port })
}

fn tcp_connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    limited(stream.set_read_timeout(Some(Duration::from_secs(5))));
    stream
}

/// Another test's ephemeral socket may get this port between the two binds.
fn tcp_relay(remote: &mut Remote) -> (u16, String) {
    for _ in 0..10 {
        let port = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap().local_addr().unwrap().port();
        let answer = remote.ask(tcp_listen(port));
        if answer["error"] != "port_in_use" {
            let proof = answer["proof"].as_str().unwrap_or_else(|| panic!("{answer}")).to_owned();
            assert_eq!(proof.len(), 32);
            assert!(proof.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
            return (port, proof);
        }
    }
    panic!("Could not reserve a port for the TCP relay");
}

#[test]
fn tcp_listen_needs_the_container_flag_and_names_a_port_in_use() {
    let home = tempfile::tempdir().unwrap();
    let port = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap().local_addr().unwrap().port();
    for flag in [None, Some("0"), Some("true")] {
        let mut remote = Remote::with_container(home.path(), flag);
        let answer = remote.ask(tcp_listen(port));
        assert_eq!(error(&answer), "listen");
        assert!(answer["text"].as_str().unwrap().contains("only available in a Collab container"));
        assert!(TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok(), "no TCP socket was bound");
    }

    let mut remote = Remote::with_container(home.path(), Some("1"));
    for invalid in [json!(0), json!(-1), json!(65536), json!(10.5), json!("12080"), Value::Null] {
        assert_eq!(error(&remote.ask(json!({ "v": 1, "do": "listen", "port": invalid }))), "request");
    }
    assert_eq!(error(&remote.ask(json!({ "v": 1, "do": "listen", "port": port, "name": "0".repeat(32) }))), "request");
    assert_eq!(error(&remote.ask(json!({ "v": 2, "do": "listen", "port": "a new shape" }))), "version");
    let taken = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    assert_eq!(remote.ask(tcp_listen(port)), json!({ "error": "port_in_use", "text": format!("Port {port} in this container is in use.") }));
}

#[test]
fn tcp_relay_gives_the_proof_once_and_closes_when_input_ends() {
    let home = tempfile::tempdir().unwrap();
    let mut remote = Remote::with_container(home.path(), Some("1"));
    let (port, proof) = tcp_relay(&mut remote);
    assert_eq!(read_all(tcp_connect(port)), proof);
    assert_eq!(read_all(tcp_connect(port)), "", "the next connection has no proof");
    drop(remote.input.take());
    assert!(remote.child.wait().unwrap().success());
    assert_eq!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap_err().kind(), std::io::ErrorKind::ConnectionRefused);
}

#[test]
fn tcp_relay_checks_that_a_restarted_group_still_owns_the_port() {
    use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    let page = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = page.local_addr().unwrap().port();
    let state = Arc::new(AtomicU16::new(port));
    let said = state.clone();
    let (restarting, asked) = std::sync::mpsc::channel();
    serve(&paths, move |command| {
        if command == "pair" {
            Some(json!({ "code": "123456", "port": port }).to_string())
        } else if said.load(Relaxed) == 0 {
            restarting.send(()).unwrap();
            Some(String::new())
        } else {
            Some(json!({ "web": true, "port": said.load(Relaxed) }).to_string())
        }
    });

    let mut remote = Remote::with_container(home.path(), Some("1"));
    let (relay, proof) = tcp_relay(&mut remote);
    assert_eq!(read_all(tcp_connect(relay)), proof);
    let id = remote.groups()["groups"][0]["id"].clone();
    assert_eq!(remote.open(&id), json!({ "code": "123456" }));
    let send = |text: &[u8]| {
        let mut stream = tcp_connect(relay);
        stream.write_all(text).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        stream
    };
    state.store(0, Relaxed);
    let desktop = send(b"first");
    asked.recv_timeout(Duration::from_secs(5)).unwrap();
    state.store(port, Relaxed);
    let mut group = page.accept().unwrap().0;
    group.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut got = String::new();
    group.read_to_string(&mut got).unwrap();
    assert_eq!(got, "first");
    group.write_all(b"answer").unwrap();
    drop(group);
    assert_eq!(read_all(desktop), "answer");

    state.store(port.wrapping_add(1), Relaxed);
    let _desktop = send(b"no bytes to the old port");
    let mut group = page.accept().unwrap().0;
    group.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    // The relay exits. The old listener sees EOF or a reset, but no content.
    match group.read(&mut [0; 32]) {
        Ok(0) => (),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => (),
        other => panic!("The old port must get no bytes: {other:?}"),
    }
    assert!(remote.child.wait().unwrap().success());
}

#[test]
fn a_kill_and_an_end_during_open_leave_no_folder_and_no_process() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "slow");
    let (send, asked) = std::sync::mpsc::channel();
    serve(&paths, move |command| {
        send.send(command.to_owned()).unwrap();
        (command != "pair").then(|| OPEN.into())
    });

    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    remote.listen(&folder);
    remote.child.kill().unwrap();
    folder.assert_gone();

    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    remote.listen(&folder);
    let id = remote.groups()["groups"][0]["id"].clone();
    remote.send(&json!({ "v": 1, "do": "open", "id": id }).to_string());
    while asked.recv_timeout(Duration::from_secs(5)).unwrap() != "pair" {}
    // requests that wait must not hide the end of the input
    for _ in 0..2 {
        remote.send(r#"{"v":1,"do":"groups"}"#);
    }
    drop(remote.input.take());
    folder.assert_gone();
    assert!(remote.child.wait().unwrap().success());

    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    remote.listen(&folder);
    remote.groups();
    let input = remote.input.as_mut().unwrap();
    let open = json!({ "v": 1, "do": "open", "id": id }).to_string() + "\n";
    // it ends while we write or after it
    let _ = input.write_all(open.repeat(20).as_bytes());
    folder.assert_gone();
    assert!(!remote.child.wait().unwrap().success(), "too many requests wait");
}

#[test]
fn a_group_that_never_ends_its_answer_is_disconnected_at_the_time_limit() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "endless");
    let listener = UnixListener::bind(&paths.sock).unwrap();
    let (send, closed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            if line.split(' ').nth(2) == Some("web") {
                while stream.write_all(b" ").is_ok() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                send.send(()).unwrap();
            }
        }
    });
    let mut remote = Remote::start(home.path());
    assert_eq!(remote.groups(), json!({ "groups": [], "more": 0 }));
    closed.recv_timeout(Duration::from_secs(2)).expect("the connection is closed while the command still runs");
    assert!(remote.child.try_wait().unwrap().is_none());
}

#[test]
fn the_byte_cap_holds_for_the_whole_line() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let home = tempfile::tempdir().unwrap();
    let length = Arc::new(AtomicUsize::new(1));
    let why = length.clone();
    serve(&group(home.path(), "one"), move |_| Some(json!({ "web": false, "why": "x".repeat(why.load(Ordering::Relaxed)) }).to_string()));
    let mut remote = Remote::start(home.path());
    let line = |list: &Value| list.to_string().len() + 1;
    let free = (64 << 10) - line(&remote.groups());
    length.store(1 + free, Ordering::Relaxed);
    let full = remote.groups();
    assert_eq!((line(&full), &full["more"]), (64 << 10, &json!(0)));
    length.store(2 + free, Ordering::Relaxed);
    assert_eq!(remote.groups(), json!({ "groups": [], "more": 1 }), "one byte more, from the outer object only");
}

#[test]
fn a_group_that_is_gone_gives_an_error_and_a_later_open_can_succeed() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "gone");
    serve(&paths, |command| Some(if command == "pair" { r#"{"code":"12345x","port":1}"#.into() } else { OPEN.into() }));
    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    remote.listen(&folder);
    let id = remote.groups()["groups"][0]["id"].clone();
    assert_eq!(error(&remote.open(&id)), "open", "not a code");
    std::fs::remove_file(&paths.sock).unwrap();
    let gone = remote.open(&id);
    assert!(error(&gone) == "open" && gone["text"].as_str().unwrap().contains("not running"), "{gone}");
    serve(&paths, |_| Some(r#"{"code":"123456","port":1}"#.into()));
    assert_eq!(remote.open(&id), json!({ "code": "123456" }));
}

/// The wanted group gets more time than the others, and no cap leaves it out.
#[test]
fn a_late_answer_of_the_wanted_group_is_in_the_list() {
    let home = tempfile::tempdir().unwrap();
    // A name that ends in a space, next to one that looks the same.
    let others: Vec<_> = (0..64).map(|n| group(home.path(), &if n == 0 { "zebra".into() } else { format!("g{n:02}") })).collect();
    let wanted = group(home.path(), "zebra ");
    let first = std::sync::atomic::AtomicBool::new(true);
    serve(&wanted, move |_| {
        if !first.swap(false, std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(3500));
        }
        Some(OPEN.into())
    });
    let mut remote = Remote::start(home.path());
    let id = remote.groups()["groups"][0]["id"].clone();
    others.iter().for_each(|paths| serve(paths, |_| Some(OPEN.into())));
    let has = |list: &Value| list["groups"].as_array().unwrap().iter().any(|row| row["id"] == id);
    let list = remote.ask(json!({ "v": 1, "do": "groups", "id": id }));
    assert!(has(&list) && list["groups"][0]["folder"] == json!(wanted.root) && list["more"] == 1, "{list}");
    let started = Instant::now();
    assert!(!has(&remote.groups()));
    assert!(!has(&remote.ask(json!({ "v": 1, "do": "groups", "id": "0".repeat(16) }))));
    assert!(started.elapsed() < Duration::from_secs(3), "nobody waits for a group that does not run");
}

/// The desktop tells the person why the wanted group is not in the list.
#[test]
fn the_list_says_why_the_wanted_group_is_not_in_it() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    let answers = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let answer = answers.clone();
    // Without an answer, it closes the connection at once.
    serve(&paths, move |_| Some(if answer.load(std::sync::atomic::Ordering::Relaxed) { OPEN.into() } else { String::new() }));
    let mut remote = Remote::start(home.path());
    let id = remote.groups()["groups"][0]["id"].clone();
    let mut list = || remote.ask(json!({ "v": 1, "do": "groups", "id": id }));
    let here = list();
    assert!(here["groups"][0]["id"] == id && here.get("missing").is_none(), "{here}");
    answers.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(list(), json!({ "groups": [], "more": 0, "missing": "no_answer" }));
    std::fs::remove_file(&paths.sock).unwrap();
    assert_eq!(list(), json!({ "groups": [], "more": 0, "missing": "not_running" }));
    assert_eq!(remote.groups(), json!({ "groups": [], "more": 0 }), "no group was wanted");
}

/// A connection reaches the picked group or nothing, whoever has its old port.
#[test]
fn a_port_that_is_no_longer_the_group_s_gets_no_byte_and_ends_the_connection() {
    // Another port, no page, no Web, and a group that does not run any more.
    for (n, now) in [r#"{"web":true,"port":1}"#, r#"{"web":true,"port":null}"#, r#"{"web":false,"why":"In a terminal."}"#, ""].into_iter().enumerate() {
        let home = tempfile::tempdir().unwrap();
        let paths = group(home.path(), "kite");
        let page = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = page.local_addr().unwrap().port();
        let state = Arc::new(std::sync::Mutex::new(json!({ "web": true, "connected": false, "port": port }).to_string()));
        let said = state.clone();
        serve(&paths, move |command| {
            Some(if command == "pair" { json!({ "code": "123456", "port": port }).to_string() } else { said.lock().unwrap().clone() })
        });
        let folder = Folder::new();
        let mut remote = Remote::start(home.path());
        remote.listen(&folder);
        folder.first();
        let id = remote.groups()["groups"][0]["id"].clone();
        remote.open(&id);
        // As the forward of ssh, it stays open for an answer.
        let send = |text: &[u8]| {
            let mut stream = folder.connect();
            stream.write_all(text).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
            stream
        };
        let _first = send(b"first");
        let mut got = String::new();
        page.accept().unwrap().0.read_to_string(&mut got).unwrap();
        assert_eq!(got, "first");

        *state.lock().unwrap() = now.into();
        if n == 3 {
            // As in a restart: it does not answer at first.
            let _waits = send(b"waits");
            std::thread::sleep(Duration::from_millis(600));
            *state.lock().unwrap() = json!({ "web": true, "port": port }).to_string();
            let mut got = String::new();
            page.accept().unwrap().0.read_to_string(&mut got).unwrap();
            assert_eq!(got, "waits");
            assert!(remote.child.try_wait().unwrap().is_none());
            continue;
        }
        let _secret = send(b"secret");
        let mut got = String::new();
        let _ = page.accept().unwrap().0.read_to_string(&mut got);
        assert_eq!(got, "", "{now}");
        assert!(remote.child.wait().unwrap().success(), "{now}");
        folder.assert_gone();
    }
}

/// The wait for a group that does not answer ends with the page and with ssh, not at its time limit.
#[test]
fn a_silent_group_holds_no_closed_connection() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    let page = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = page.local_addr().unwrap().port();
    let silent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let quiet = silent.clone();
    let (send, asked) = std::sync::mpsc::channel();
    serve(&paths, move |command| match command {
        "pair" => Some(json!({ "code": "123456", "port": port }).to_string()),
        _ if quiet.load(std::sync::atomic::Ordering::Relaxed) => {
            send.send(()).unwrap();
            None
        }
        _ => Some(OPEN.into()),
    });
    let folder = Folder::new();
    let mut remote = Remote::start(home.path());
    remote.listen(&folder);
    folder.first();
    let id = remote.groups()["groups"][0]["id"].clone();
    remote.open(&id);
    silent.store(true, std::sync::atomic::Ordering::Relaxed);
    let soon = Duration::from_secs(3);
    for sent in [&b""[..], b"half a request"] {
        let mut left = folder.connect();
        left.write_all(sent).unwrap();
        let (mut relayed, _) = page.accept().unwrap();
        relayed.set_read_timeout(Some(soon)).unwrap();
        asked.recv_timeout(soon).unwrap();
        drop(left);
        assert_eq!(relayed.read(&mut [0; 32]).unwrap(), 0, "it ends without a byte");
        assert!(remote.child.try_wait().unwrap().is_none(), "the other connections go on");
    }
    let _waits = folder.connect();
    asked.recv_timeout(soon).unwrap();
    let ended = Instant::now();
    drop(remote.input.take());
    assert!(remote.child.wait().unwrap().success() && ended.elapsed() < soon);
    folder.assert_gone();
}

#[test]
fn the_list_has_a_cap_on_groups_and_on_bytes() {
    let home = tempfile::tempdir().unwrap();
    for n in 0..66 {
        // one that is too long for the answer, and small ones after it
        let why = if n == 0 { "x".repeat(70_000) } else { "closed".into() };
        serve(&group(home.path(), &format!("g{n:02}")), move |_| Some(json!({ "web": false, "why": why }).to_string()));
    }
    let list = Remote::start(home.path()).groups();
    let rows = list["groups"].as_array().unwrap();
    assert_eq!((rows.len(), &list["more"]), (63, &json!(3)));
    assert!(rows[0]["folder"].as_str().unwrap().ends_with("g01") && list.to_string().len() < 64 << 10);
}

#[test]
fn a_member_s_shell_cannot_use_it() {
    let out = Command::new(env!("CARGO_BIN_EXE_collab")).args(["web", "remote"]).env("COLLAB_MEMBER", "ann").stdin(Stdio::null()).output().unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8(out.stderr).unwrap().contains("Only the person can get a pairing code"));
}
