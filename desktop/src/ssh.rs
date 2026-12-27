//! `Connect over SSH…`: one process of the system's `ssh` signs in, carries
//! the requests to `collab web remote` on the host and forwards a local port
//! to the socket that this command makes there. `ssh` asks for a password
//! through the helper of `collab::runtime::askpass`, which is this program
//! (on Unix under another name). The app reads no key file and keeps no password.
//! No page loads before `Connection` has proved that the local port is the
//! forward of its own `ssh`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use collab::harness::sign_in::DesktopReturn;
#[cfg(unix)]
use collab::platform::ipc::desktop::endpoint;
use collab::platform::ipc::{bind, next, wake};
use collab::platform::proc;
use collab::runtime::askpass::{self, Askpass, Question};
use serde_json::{Value, json};

mod failure;
mod host;
#[cfg(windows)]
mod windows;
mod wire;

pub use failure::Failure;
pub use host::Host;
pub use wire::{Code, Group, Groups, Missing, Start, is_id};

/// The host's login shell reads this, fish too: no backslash and no single
/// quote inside. An SSH command's PATH often has no `~/.local/bin`, where
/// `install.sh` puts collab.
const REMOTE: &str =
    r#"sh -c 'for c in collab "$HOME/.local/bin/collab"; do if command -v "$c" >/dev/null 2>&1; then exec "$c" web remote; fi; done; exit 127'"#;
const NOT_FOUND: i32 = 127;
/// What the person's ssh settings must not change for this connection.
const OPTIONS: [&str; 14] = [
    // A busy port of their own `LocalForward` must not end the connection.
    "ExitOnForwardFailure=no",
    "ClearAllForwardings=no",
    "RemoteCommand=none",
    "ControlMaster=no",
    "ControlPath=none",
    "ForkAfterAuthentication=no",
    "PermitLocalCommand=no",
    "SessionType=default",
    "StdinNull=no",
    // It would refuse each question without asking.
    "BatchMode=no",
    // `failure` reads what ssh says.
    "LogLevel=INFO",
    // It does not count the time of a question.
    "ConnectTimeout=20",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
];
/// How long the host has for an answer. Its own limit for the list is 3 s.
const ANSWER: Duration = Duration::from_secs(20);
const PROOF: Duration = Duration::from_secs(10);
/// How long the relay's port in a container can still have another one.
#[cfg(unix)]
const PORT_FREE: Duration = Duration::from_secs(30);
/// How long a cancel can wait for the local port.
const STEP: Duration = Duration::from_millis(100);
/// How long ssh has to end, and its last words to arrive, after its output ended.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// Another program can take the picked port before ssh does.
const PORTS: usize = 3;
const STDERR_BYTES: usize = 16 << 10;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A question of `ssh` for the person. Dropped, it is a no.
pub enum Prompt {
    Secret {
        text: String,
        answer: SecretAnswer,
    },
    /// The host key of an unknown host, or another yes or no. Typed text
    /// cannot answer it.
    YesNo {
        text: String,
        answer: YesNoAnswer,
    },
}

pub struct SecretAnswer(Sender<String>);

impl SecretAnswer {
    /// ssh reads one line.
    pub fn send(self, secret: String) {
        if !secret.contains(['\n', '\r', '\0']) {
            let _ = self.0.send(secret);
        }
    }
}

pub struct YesNoAnswer(Sender<String>);

impl YesNoAnswer {
    pub fn send(self, yes: bool) {
        let _ = self.0.send(if yes { "yes" } else { "no" }.into());
    }
}

impl From<Question> for Prompt {
    fn from(question: Question) -> Self {
        let Question { prompt: text, confirm, answer, .. } = question;
        // ssh gives no hint with its question about a host key.
        if confirm || text.contains("(yes/no") {
            return Self::YesNo { text, answer: YesNoAnswer(answer) };
        }
        Self::Secret { text, answer: SecretAnswer(answer) }
    }
}

/// The app's SSH connections and, on Unix, the socket where their helpers ask.
pub struct Hosts {
    ssh: PathBuf,
    /// Only this user can enter it. It holds the socket and the helper's link.
    #[cfg(unix)]
    folder: PathBuf,
    helper: PathBuf,
    #[cfg(unix)]
    askpass: Arc<Askpass>,
    #[cfg(unix)]
    listener: Mutex<Option<Questions>>,
    attempts: Mutex<Vec<Weak<Attempt>>>,
    windows: Arc<Mutex<HashMap<String, Connection>>>,
    /// The app listens for one sign-in at a time, whatever tab it is in.
    pub(crate) sign_in_return: DesktopReturn,
    stopped: AtomicBool,
}

/// The local ports of the saved hosts. A page keeps its settings by its port.
#[derive(Default)]
pub struct Ports {
    /// The one of this host.
    pub own: Option<u16>,
    pub others: Vec<u16>,
}

impl Ports {
    fn free(&self) -> io::Result<u16> {
        loop {
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port();
            if !self.others.contains(&port) {
                return Ok(port);
            }
        }
    }
}

impl Hosts {
    /// Only the one app that owns the desktop endpoint may call this: it
    /// takes the place of a socket that a crash left.
    #[cfg(unix)]
    pub fn new() -> io::Result<Self> {
        let folder = endpoint()?.parent().ok_or(io::ErrorKind::NotFound)?.to_owned();
        let system = PathBuf::from("/usr/bin/ssh");
        let ssh = if system.exists() { system } else { "ssh".into() };
        Ok(Self::with(ssh, folder, std::env::current_exe()?))
    }

    #[cfg(windows)]
    pub fn new() -> io::Result<Self> {
        Ok(Self::with(windows::client()?, std::env::current_exe()?))
    }

    pub(crate) fn with(ssh: PathBuf, #[cfg(unix)] folder: PathBuf, helper: PathBuf) -> Self {
        Self {
            ssh,
            #[cfg(unix)]
            folder,
            helper,
            #[cfg(unix)]
            askpass: Arc::default(),
            #[cfg(unix)]
            listener: Mutex::default(),
            attempts: Mutex::default(),
            windows: Arc::default(),
            sign_in_return: DesktopReturn::default(),
            stopped: AtomicBool::new(false),
        }
    }

    /// What `connect` needs: its owner can cancel it from another thread.
    pub fn attempt(&self) -> Arc<Attempt> {
        let attempt = Arc::new(Attempt::default());
        let mut attempts = lock(&self.attempts);
        attempts.retain(|attempt| attempt.strong_count() > 0);
        attempts.push(Arc::downgrade(&attempt));
        if self.stopped.load(Ordering::Acquire) {
            attempt.cancel();
        }
        attempt
    }

    /// Signs in to `host` and starts collab there. It waits for the person
    /// as long as a question is open.
    pub fn connect(&self, host: &Host, ports: &Ports, attempt: &Arc<Attempt>, asked: impl Fn(Prompt) + Send + Sync + 'static) -> Result<Connection, Failure> {
        let asked = Arc::new(asked);
        // A port that is taken now would only cost a sign-in.
        let mut own = ports.own.filter(|&port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
        for _ in 0..PORTS {
            let port = own.take().map_or_else(|| ports.free(), Ok)?;
            match self.connect_at(host, port, attempt, asked.clone()) {
                Err(Failure::PortTaken) => {}
                result => return result,
            }
        }
        Err(Failure::PortTaken)
    }

    fn connect_at(&self, host: &Host, port: u16, attempt: &Arc<Attempt>, asked: Arc<impl Fn(Prompt) + Send + Sync + 'static>) -> Result<Connection, Failure> {
        let name = random_name()?;
        let mut command = Command::new(&self.ssh);
        #[cfg(all(test, windows))]
        command.args(windows::tests::settings());
        command.args(["-T", "-a", "-x", "-L", &format!("127.0.0.1:{port}:/tmp/collab-{name}/s")]);
        command.args(OPTIONS.iter().flat_map(|option| ["-o", option])).args(["--", host.as_str(), REMOTE]);
        command.current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        windows::prepare(&mut command, &self.ssh)?;
        // On Windows the questions end when the person is signed in.
        let (askpass, _questions) = self.questions(&mut command)?;
        let ssh = attempt.start(Some(&askpass), || {
            let asked = asked.clone();
            askpass.start_hidden(&mut command, move |question| asked(question.into()))
        })?;
        let mut connection = Connection::new(ssh, attempt, port, false);
        connection.hello(None)?;
        connection.prove(&name)?;
        Ok(connection)
    }

    /// Lets the programs of `command` ask on the app's socket.
    #[cfg(unix)]
    fn questions(&self, command: &mut Command) -> io::Result<(Arc<Askpass>, Option<Questions>)> {
        let socket = self.listen()?;
        askpass::offer(command, &self.folder, &socket, &self.helper)?;
        Ok((self.askpass.clone(), None))
    }

    /// Lets the programs of `command` ask on a pipe that no other connection
    /// has: the helper of another one is refused there.
    #[cfg(windows)]
    fn questions(&self, command: &mut Command) -> io::Result<(Arc<Askpass>, Option<Questions>)> {
        let (askpass, pipe) = (Arc::<Askpass>::default(), PathBuf::from(format!("ssh-{}", random_name()?)));
        let questions = Questions::start(&pipe, askpass.clone())?;
        askpass::offer_program(command, &pipe, &self.helper);
        Ok((askpass, Some(questions)))
    }

    /// The socket's path. The first connection opens it.
    #[cfg(unix)]
    fn listen(&self) -> io::Result<PathBuf> {
        let path = self.folder.join("askpass.sock");
        let mut listener = lock(&self.listener);
        if listener.is_none() {
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            *listener = Some(Questions::start(&path, self.askpass.clone())?);
        }
        Ok(path)
    }

    /// The connection ends with this window. `ended` runs when it ends before.
    pub fn hold(&self, window: &str, mut connection: Connection, ended: impl FnOnce() + Send + 'static) {
        let answers = std::mem::replace(&mut connection.answers, sync_channel(0).1);
        {
            let mut windows = lock(&self.windows);
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            windows.insert(window.to_owned(), connection);
        }
        let (windows, window) = (self.windows.clone(), window.to_owned());
        thread::spawn(move || {
            // Nothing is asked any more, so a line is an end too.
            let _ = answers.recv();
            let connection = lock(&windows).remove(&window);
            if let Some(connection) = connection {
                drop(connection);
                ended();
            }
        });
    }

    /// Whether this window has a connection now.
    pub(crate) fn holds(&self, window: &str) -> bool {
        lock(&self.windows).contains_key(window)
    }

    pub fn closed(&self, window: &str) {
        // The end of ssh is waited for without the lock.
        let connection = lock(&self.windows).remove(window);
        drop(connection);
    }

    /// The app ends: no connection and no question stays.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        for attempt in std::mem::take(&mut *lock(&self.attempts)) {
            if let Some(attempt) = attempt.upgrade() {
                attempt.cancel();
            }
        }
        lock(&self.windows).clear();
        #[cfg(unix)]
        {
            *lock(&self.listener) = None;
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn random_name() -> io::Result<String> {
    let mut bytes = [0; 16];
    #[cfg(unix)]
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    #[cfg(windows)]
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// Where the helpers of a running `ssh` ask.
struct Questions {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
    accepts: Option<thread::JoinHandle<()>>,
}

impl Questions {
    fn start(path: &Path, askpass: Arc<Askpass>) -> io::Result<Self> {
        let listener = bind(path)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let accepts = thread::Builder::new().name("ssh questions".into()).spawn(move || {
            loop {
                let stream = next(&listener);
                if stop.load(Ordering::Acquire) {
                    return;
                }
                // Without a free descriptor, accept fails at once each time.
                let Ok(stream) = stream else {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let (askpass, stop) = (askpass.clone(), stop.clone());
                // A failed start closes the connection, which is a no.
                let _ = thread::Builder::new().name("ssh question".into()).spawn(move || askpass.serve_helper(stream, || stop.load(Ordering::Acquire)));
            }
        })?;
        Ok(Self { path: path.to_owned(), stopping, accepts: Some(accepts) })
    }
}

impl Drop for Questions {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let (Ok(_wake), Some(accepts)) = (wake(&self.path), self.accepts.take()) {
            let _ = accepts.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Connects to a group in a container of this computer: `command` runs collab's
/// relay there, whose port `listen` is `port` here. It asks nothing.
#[cfg(unix)]
pub(crate) fn attach(command: &mut Command, port: u16, listen: u16, attempt: &Arc<Attempt>) -> Result<Connection, Failure> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let relay = attempt.start(None, || proc::spawn_group(command))?;
    let mut connection = Connection::new(relay, attempt, port, true);
    connection.hello(Some(ANSWER))?;
    let end = Instant::now() + PORT_FREE;
    let proof = loop {
        match connection.ask(json!({ "v": wire::PROTOCOL, "do": "listen", "port": listen })) {
            // The relay of an earlier connection still ends.
            Err(Failure::PortInUse(_)) if Instant::now() < end => thread::sleep(STEP),
            answer => break wire::proof(&answer?).ok_or(Failure::Answer)?,
        }
    };
    if connection.proves(&proof) {
        return Ok(connection);
    }
    Err(if attempt.runs(connection.pid) { Failure::PortTaken } else { connection.ended(true) })
}

/// One `ssh` or `exec` process, or the wish for none.
#[derive(Default)]
pub struct Attempt(Mutex<State>);

#[derive(Default)]
struct State {
    cancelled: bool,
    running: Option<Running>,
    /// Its exit code, None when a signal ended it.
    exit: Option<i32>,
}

struct Running {
    child: Child,
    /// Where `ssh` asks.
    askpass: Option<Arc<Askpass>>,
}

impl Running {
    /// ssh is waited for. A `ProxyCommand` of the person can still run in its group.
    fn ended(self) {
        let pid = self.child.id();
        if let Some(askpass) = self.askpass {
            askpass.end(pid);
        }
        if proc::group_left(pid) {
            let _ = proc::kill_group(pid);
        }
        proc::ended(pid);
    }
}

struct Started {
    pid: u32,
    input: ChildStdin,
    output: ChildStdout,
    errors: ChildStderr,
}

impl Attempt {
    pub fn cancel(&self) {
        let mut state = lock(&self.0);
        state.cancelled = true;
        Self::end(&mut state);
    }

    #[cfg(unix)]
    pub(crate) fn cancelled(&self) -> bool {
        lock(&self.0).cancelled
    }

    /// Whether the `ssh` that was started as `pid` was neither ended nor cancelled.
    fn runs(&self, pid: u32) -> bool {
        lock(&self.0).running.as_ref().is_some_and(|running| running.child.id() == pid)
    }

    /// Ends the `ssh` that was started as `pid`. A later one goes on.
    fn kill(&self, pid: u32) {
        let mut state = lock(&self.0);
        if state.running.as_ref().is_some_and(|running| running.child.id() == pid) {
            Self::end(&mut state);
        }
    }

    fn end(state: &mut State) {
        if let Some(mut running) = state.running.take() {
            let _ = proc::kill_group(running.child.id());
            let _ = running.child.wait();
            running.ended();
        }
    }

    fn start(&self, askpass: Option<&Arc<Askpass>>, mut spawn: impl FnMut() -> io::Result<Child>) -> Result<Started, Failure> {
        let (mut state, mut child) = loop {
            let mut state = lock(&self.0);
            if state.cancelled {
                return Err(Failure::Cancelled);
            }
            state.exit = None;
            match spawn() {
                Err(error) if proc::shell_starts(&error) => {}
                child => break (state, child?),
            }
            // A cancel can come now.
            drop(state);
            thread::sleep(Duration::from_millis(5));
        };
        let (pid, pipes) = (child.id(), (child.stdin.take(), child.stdout.take(), child.stderr.take()));
        state.running = Some(Running { child, askpass: askpass.cloned() });
        let (Some(input), Some(output), Some(errors)) = pipes else {
            Self::end(&mut state);
            return Err(io::Error::other("the connection has no input or output").into());
        };
        Ok(Started { pid, input, output, errors })
    }

    /// The `ssh` that was started as `pid` closed its output: wait for its end.
    fn finish(&self, pid: u32) {
        let end = Instant::now() + LAST_WORDS;
        loop {
            let mut state = lock(&self.0);
            let Some(running) = state.running.as_mut().filter(|running| running.child.id() == pid) else { return };
            match running.child.try_wait() {
                Ok(Some(status)) => {
                    state.exit = status.code();
                    if let Some(running) = state.running.take() {
                        running.ended();
                    }
                    return;
                }
                Ok(None) if Instant::now() < end => {}
                _ => return Self::end(&mut state),
            }
            drop(state);
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The host's lines, in order. The channel closes after ssh ended.
fn answers(output: ChildStdout, attempt: &Arc<Attempt>, pid: u32) -> Receiver<Option<Vec<u8>>> {
    let (send, answers) = sync_channel(1);
    let attempt = attempt.clone();
    thread::spawn(move || {
        let mut output = io::BufReader::new(output);
        while let Ok(Some(line)) = wire::read_line(&mut output) {
            let too_long = line.is_none();
            // A host that writes more than it is asked for fills the channel
            // and then its own pipe.
            if send.send(line).is_err() || too_long {
                attempt.kill(pid);
                return;
            }
        }
        attempt.finish(pid);
    });
    answers
}

/// The last part of what ssh wrote for the person.
#[derive(Default)]
struct Said {
    text: Mutex<Vec<u8>>,
    ended: AtomicBool,
}

impl Said {
    fn text(&self) -> String {
        String::from_utf8_lossy(&lock(&self.text)).into_owned()
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    fn wait(&self, until: impl Fn(&Self) -> bool) {
        let end = Instant::now() + LAST_WORDS;
        while !until(self) && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn said(mut errors: ChildStderr) -> Arc<Said> {
    let said = Arc::new(Said::default());
    let keep = said.clone();
    thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(count @ 1..) = errors.read(&mut buffer) {
            let mut text = lock(&keep.text);
            text.extend_from_slice(&buffer[..count]);
            let over = text.len().saturating_sub(STDERR_BYTES);
            text.drain(..over);
        }
        keep.ended.store(true, Ordering::Release);
    });
    said
}

/// All that the listener on `port` says before it closes the connection.
/// None when it fails, says more than `limit`, is still open at `end`, or
/// when `goes_on` is false.
fn first_words(port: u16, limit: usize, end: Instant, goes_on: impl Fn() -> bool) -> Option<Vec<u8>> {
    use io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    let waits = |error: &io::Error| matches!(error.kind(), Interrupted | TimedOut | WouldBlock);
    let goes_on = || Instant::now() < end && goes_on();
    let (mut stream, mut words, mut buffer) = (None, Vec::new(), [0; 64]);
    while words.len() <= limit && goes_on() {
        let Some(open) = &mut stream else {
            match TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), STEP) {
                Ok(new) => {
                    new.set_read_timeout(Some(STEP)).ok()?;
                    stream = Some(new);
                }
                Err(error) if waits(&error) => {}
                Err(_) => return None,
            }
            continue;
        };
        match open.read(&mut buffer) {
            // The end of ssh closes it too.
            Ok(0) => return goes_on().then_some(words),
            Ok(count) => words.extend_from_slice(&buffer[..count]),
            Err(error) if waits(&error) => {}
            Err(_) => return None,
        }
    }
    None
}

/// A host that the person is signed in to, or a container of this computer.
/// Its end is the end of ssh, of the forward and of the command on the host.
pub struct Connection {
    container: bool,
    input: ChildStdin,
    answers: Receiver<Option<Vec<u8>>>,
    said: Arc<Said>,
    attempt: Arc<Attempt>,
    pid: u32,
    port: u16,
    listed: Vec<String>,
}

impl Connection {
    fn new(process: Started, attempt: &Arc<Attempt>, port: u16, container: bool) -> Self {
        Self {
            container,
            input: process.input,
            answers: answers(process.output, attempt, process.pid),
            said: said(process.errors),
            attempt: attempt.clone(),
            pid: process.pid,
            port,
            listed: Vec::new(),
        }
    }

    /// Where the group's page is, after `open` gave a code.
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The running groups of the host. It changes nothing there. The host waits longer for the one with the id `wanted`.
    pub fn groups(&mut self, wanted: Option<&str>) -> Result<Groups, Failure> {
        let mut request = json!({ "v": wire::PROTOCOL, "do": "groups" });
        if let Some(wanted) = wanted {
            request["id"] = wanted.into();
        }
        let groups = Groups::read(&self.ask(request)?).ok_or(Failure::Answer)?;
        self.listed = groups.rows.iter().map(|group| group.id.clone()).collect();
        Ok(groups)
    }

    pub fn start(&mut self, folder: &str) -> Result<Start, Failure> {
        let request = json!({ "v": wire::PROTOCOL, "do": "start", "folder": folder });
        let request = format!("{request}\n");
        // The host ends the relay if the JSON line, including its newline, exceeds 4 KiB.
        if request.len() > 4096 {
            return Ok(Start::NoSuchFolder);
        }
        match self.ask_line(&request) {
            Ok(line) => Ok(Start::read(&line)),
            Err(Failure::Answer) => Ok(Start::Failed(String::new())),
            Err(failure) => Err(failure),
        }
    }

    /// A new pairing code of a listed group. It ends the group's older window.
    pub fn open(&mut self, id: &str) -> Result<Code, Failure> {
        if !self.listed.iter().any(|listed| listed == id) {
            return Err(Failure::NoGroup);
        }
        Code::read(&self.ask(json!({ "v": wire::PROTOCOL, "do": "open", "id": id }))?).ok_or(Failure::Answer)
    }

    /// A login script can write before collab does: those lines are left out.
    /// While the person can be asked it has no time limit.
    fn hello(&mut self, limit: Option<Duration>) -> Result<(), Failure> {
        let mut before = 0;
        loop {
            let line = limit.map_or_else(|| self.answers.recv().map_err(|_| RecvTimeoutError::Disconnected), |limit| self.answers.recv_timeout(limit));
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) => return Err(Failure::Answer),
                Err(RecvTimeoutError::Timeout) => return Err(Failure::TimedOut),
                Err(RecvTimeoutError::Disconnected) => return Err(self.ended(false)),
            };
            if let Some(hello) = wire::hello(&line) {
                return hello;
            }
            before += line.len();
            if before > wire::BEFORE_HELLO {
                return Err(Failure::Answer);
            }
        }
    }

    /// Only the forward of this `ssh` gives the value that the host just made.
    fn prove(&mut self, name: &str) -> Result<(), Failure> {
        let proof = wire::proof(&self.ask(json!({ "v": wire::PROTOCOL, "do": "listen", "name": name }))?).ok_or(Failure::Answer)?;
        // ssh listens before it starts the command.
        if self.proves(&proof) {
            return Ok(());
        }
        let runs = || self.attempt.runs(self.pid);
        let refused = |said: &Said| said.text().contains("open failed");
        self.said.wait(|said| refused(said) || said.ended());
        match () {
            () if self.said.ended() || !runs() => Err(self.ended(true)),
            () if refused(&self.said) => Err(Failure::ForwardRefused),
            () => Err(Failure::PortTaken),
        }
    }

    /// Whether the local port gives `proof`. This sends nothing there.
    fn proves(&self, proof: &str) -> bool {
        let words = first_words(self.port, proof.len(), Instant::now() + PROOF, || self.attempt.runs(self.pid));
        words.is_some_and(|words| words == proof.as_bytes())
    }

    fn ask(&mut self, request: Value) -> Result<Value, Failure> {
        wire::answer(&self.ask_line(&format!("{request}\n"))?)
    }

    fn ask_line(&mut self, request: &str) -> Result<Vec<u8>, Failure> {
        // A failed write means that ssh ended, which the answer says.
        let _ = self.input.write_all(request.as_bytes());
        match self.answers.recv_timeout(ANSWER) {
            Ok(line) => line.ok_or(Failure::Answer),
            Err(RecvTimeoutError::Timeout) => Err(Failure::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(self.ended(true)),
        }
    }

    fn ended(&self, signed_in: bool) -> Failure {
        self.said.wait(Said::ended);
        let state = lock(&self.attempt.0);
        match () {
            () if state.cancelled => Failure::Cancelled,
            () if self.container => Failure::of_exec(&self.said.text()),
            () => Failure::of_ssh(state.exit, &self.said.text(), signed_in),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.attempt.kill(self.pid);
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
