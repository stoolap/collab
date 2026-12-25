//! `collab web remote`: the far end of Collab Desktop's `Connect over SSH…`.
//! The desktop starts it through the person's `ssh` and writes one JSON
//! request per line. It lists the groups that run here, gets a pairing code
//! for one of them and relays the desktop's connections to that group's Web
//! port. `ssh` forwards to a private Unix socket. In a container the relay
//! can also listen on an IPv4 port. The end of stdin ends either relay.

use std::io::{self, BufRead, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::shim;
use crate::platform::ipc;
use crate::platform::paths::{self, Paths};

mod start;

const PROTOCOL: u32 = 1;
const LINE_MAX: u64 = 4 << 10;
const GROUPS_MAX: usize = 64;
/// The bytes of the whole answer line. A group that does not fit is left out whole.
const GROUPS_BYTES: usize = 64 << 10;
/// Requests that can wait while one is answered. The desktop sends one at a time.
const REQUESTS_MAX: usize = 8;
/// How long all groups together have to say their state.
const GROUPS_WAIT: Duration = Duration::from_secs(3);
/// The same for the one group that the desktop wants back. The desktop waits 20 s for the list.
const WANTED_WAIT: Duration = Duration::from_secs(15);
/// How long a group that restarts has to say that a port is still its own.
const OWNER_WAIT: Duration = Duration::from_secs(20);
const OWNER_RETRY: Duration = Duration::from_millis(200);
/// It waits for the end of our process, also by SIGKILL, and then removes
/// what `listen` made. It removes nothing else.
const CLEAN_UP: &str = r#"trap '' HUP INT TERM; read -r _; rm -f -- "$1/s"; rmdir -- "$1""#;

/// Only `v` counts in a line of another version.
#[derive(Deserialize)]
struct Request {
    v: u32,
    #[serde(rename = "do", default)]
    what: String,
    #[serde(default, deserialize_with = "present")]
    name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    port: Option<Value>,
    /// The group to `open`. `groups` waits longer for it and never leaves it out for the count.
    #[serde(default)]
    id: String,
    #[serde(default)]
    folder: Option<Value>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

pub fn run() -> io::Result<()> {
    if std::env::var_os("COLLAB_MEMBER").is_some() {
        return Err(io::Error::other(crate::runtime::pairing::MEMBER));
    }
    let mut out = io::stdout().lock();
    writeln!(out, "{}", json!({ "v": PROTOCOL, "collab": env!("CARGO_PKG_VERSION") }))?;
    let (send, requests) = mpsc::sync_channel(REQUESTS_MAX);
    // This thread waits for stdin only, so it always sees its end.
    thread::Builder::new().name("remote requests".into()).spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(Some(line)) = read_line(&mut input) {
            let too_long = line.is_none();
            if send.try_send(line).is_err() {
                eprintln!("collab: too many requests wait for an answer");
                std::process::exit(1);
            }
            if too_long {
                let _ = io::copy(&mut input, &mut io::sink());
            }
        }
        std::process::exit(0);
    })?;
    let mut remote = Remote::default();
    for line in requests {
        let Some(line) = line else {
            return writeln!(out, "{}", error("request", "The request line is too long."));
        };
        let answer = remote.answer(&line).unwrap_or_else(|(kind, text)| error(kind, &text));
        writeln!(out, "{answer}")?;
    }
    Ok(())
}

fn error(kind: &str, text: &str) -> Value {
    json!({ "error": kind, "text": text })
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What the desktop calls a group. It keeps the id for a later connection.
fn id(paths: &Paths) -> String {
    format!("{:016x}", paths::project_id(&paths.root))
}

/// None at the end; an inner None for a line over the cap.
fn read_line(input: &mut impl BufRead) -> io::Result<Option<Option<Vec<u8>>>> {
    let mut line = Vec::new();
    input.take(LINE_MAX + 1).read_until(b'\n', &mut line)?;
    Ok(if line.len() as u64 > LINE_MAX { Some(None) } else { line.ends_with(b"\n").then_some(Some(line)) })
}

#[derive(Default)]
struct Remote {
    relay: Option<Relay>,
    /// The groups of the last answer to `groups`, by the ids it gave.
    listed: Vec<(String, Paths)>,
}

struct Relay {
    /// The id of the group that `open` gave a code for.
    picked: Option<String>,
    /// That group and its port, None before `open`.
    target: Target,
    /// Its end starts `CLEAN_UP`.
    _clean_up: Option<ChildStdin>,
}

type Target = Arc<Mutex<Option<(Arc<Paths>, u16)>>>;
type Refused = (&'static str, String);

fn lock(target: &Target) -> MutexGuard<'_, Option<(Arc<Paths>, u16)>> {
    target.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Remote {
    fn answer(&mut self, line: &[u8]) -> Result<Value, Refused> {
        let request: Request = serde_json::from_slice(line).map_err(|_| ("request", "Collab could not read this request.".into()))?;
        if request.v != PROTOCOL {
            let version = env!("CARGO_PKG_VERSION");
            return Err(("version", format!("Collab {version} on this host does not work with this Collab Desktop. Update the older one: `collab update`.")));
        }
        match request.what.as_str() {
            "listen" => self.listen(request.name.as_deref(), request.port.as_ref()),
            "groups" => self.groups(&request.id).map_err(|error| ("group", error.to_string())),
            "start" => start::group(request.folder.as_ref().and_then(Value::as_str).unwrap_or_default(), WANTED_WAIT),
            "open" if !is_hex(&request.id, 16) => Err(("request", "This is not a group's id.".into())),
            "open" => self.open(&request.id),
            _ => Err(("request", "Collab does not know this request.".into())),
        }
    }

    fn listen(&mut self, name: Option<&str>, port: Option<&Value>) -> Result<Value, Refused> {
        let port = match (name, port) {
            (None, Some(port)) => Some(
                port.as_u64()
                    .and_then(|port| u16::try_from(port).ok())
                    .filter(|&port| port != 0)
                    .ok_or_else(|| ("request", "The port must be an integer from 1 to 65535.".to_owned()))?,
            ),
            (Some(_), Some(_)) => return Err(("request", "Use either a socket folder name or a port, not both.".into())),
            (Some(name), None) if is_hex(name, 32) => None,
            _ => return Err(("request", "This is not a name for the socket folder.".into())),
        };
        if self.relay.is_some() {
            return Err(("listen", "This connection already listens.".into()));
        }
        let (relay, proof) = if let Some(port) = port {
            if std::env::var_os("COLLAB_CONTAINER").as_deref() != Some(std::ffi::OsStr::new("1")) {
                return Err(("listen", "TCP relay is only available in a Collab container.".into()));
            }
            let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|error| {
                if error.kind() == io::ErrorKind::AddrInUse {
                    ("port_in_use", format!("Port {port} in this container is in use."))
                } else {
                    ("listen", error.to_string())
                }
            })?;
            start_relay(move || listener.accept().map(|(stream, _)| stream), None)
        } else {
            listen_unix(name.unwrap_or_default())
        }
        .map_err(|error| ("listen", error.to_string()))?;
        self.relay = Some(relay);
        Ok(json!({ "proof": proof }))
    }

    /// Reads only: it gives no code and starts no server. `wanted` is an id of an earlier list, or empty.
    /// `missing` in the answer says why that group is not in it.
    fn groups(&mut self, wanted: &str) -> io::Result<Value> {
        let mut running: Vec<_> = paths::groups(&paths::collab_home()?)?.into_iter().filter_map(|(root, data)| running(&root, &data)).collect();
        let is_wanted = |paths: &Paths| id(paths) == wanted;
        running.sort_unstable_by(|a, b| is_wanted(b).cmp(&is_wanted(a)).then_with(|| a.root.cmp(&b.root)));
        let mut more = running.len().saturating_sub(GROUPS_MAX);
        running.truncate(GROUPS_MAX);
        let named = !wanted.is_empty();
        let wanted = running.first().is_some_and(is_wanted);

        let started = Instant::now();
        let mut answers: Vec<_> = running.iter().map(|_| None).collect();
        thread::scope(|scope| {
            let (send, states) = mpsc::channel();
            let mut open = Vec::new();
            for (index, paths) in running.iter().enumerate() {
                let Ok(socket) = ipc::connect_now(&paths.sock) else { continue };
                let Ok(wake) = ipc::connection_wake(&socket) else { continue };
                open.push(wake);
                let send = send.clone();
                // A failed start closes the connection and leaves the group out.
                let _ = thread::Builder::new().name("remote group".into()).spawn_scoped(scope, move || send.send((index, web_state(socket))));
            }
            drop(send);
            let mut wait = if wanted { WANTED_WAIT } else { GROUPS_WAIT };
            while let Ok((index, state)) = states.recv_timeout(wait.saturating_sub(started.elapsed())) {
                answers[index] = state;
                if index == 0 {
                    wait = GROUPS_WAIT;
                }
            }
            // This ends the threads that still read.
            for wake in &open {
                let _ = ipc::disconnect(wake);
            }
        });

        self.listed.clear();
        let mut rows = Vec::new();
        // the line without its groups, with the most digits `more` can have
        let mut list = json!({ "groups": [], "more": more + running.len() });
        if named && !wanted {
            list["missing"] = "not_running".into();
        } else if wanted && answers[0].is_none() {
            list["missing"] = "no_answer".into();
        }
        // and its end
        let mut bytes = list.to_string().len() + 1;
        for (paths, state) in running.into_iter().zip(answers) {
            let Some(WebState { web, connected, why, .. }) = state else { continue };
            let id = id(&paths);
            let row = json!({ "id": id, "folder": paths.root.to_string_lossy(), "web": web, "connected": connected, "why": why });
            let size = row.to_string().len() + usize::from(!rows.is_empty());
            if bytes + size > GROUPS_BYTES {
                more += 1;
                continue;
            }
            bytes += size;
            rows.push(row);
            self.listed.push((id, paths));
        }
        (list["groups"], list["more"]) = (rows.into(), more.into());
        Ok(list)
    }

    /// Again for the same group, it gives a new code. A connection never
    /// changes its group: the page of the first one is still open on it.
    fn open(&mut self, id: &str) -> Result<Value, Refused> {
        #[derive(Deserialize)]
        struct Pair {
            code: String,
            port: u16,
        }
        let refused = |text: &str| ("open", text.to_owned());
        let relay = self.relay.as_mut().ok_or_else(|| refused("This connection does not listen yet."))?;
        if relay.picked.as_ref().is_some_and(|picked| picked != id) {
            return Err(refused("This connection already has another group."));
        }
        let (_, paths) = self.listed.iter().find(|(listed, _)| listed == id).ok_or_else(|| refused("This group is not in the list."))?;
        let answer = shim::ask(paths, &paths::person(), "pair", "", "").map_err(|error| refused(&error.to_string()))?;
        let pair = serde_json::from_str::<Pair>(&answer)
            .ok()
            .filter(|pair| pair.port != 0 && pair.code.len() == 6 && pair.code.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| refused("The group gave no usable pairing code."))?;
        *lock(&relay.target) = Some((Arc::new(paths.clone()), pair.port));
        relay.picked = Some(id.into());
        Ok(json!({ "code": pair.code }))
    }
}

/// The group of this folder, when it runs. An SSH session can have another
/// environment than the terminal that started the group, so its socket can
/// be in either place that `Paths::for_dir` uses.
fn running(root: &Path, data: &Path) -> Option<Paths> {
    let mut paths = Paths::for_dir(root).ok()?;
    if paths::canonical(&paths.data).ok()? != paths::canonical(data).ok()? {
        return None;
    }
    let mut sockets = vec![paths.sock.clone()];
    if std::env::var_os("COLLAB_HOME").is_none() {
        // SAFETY: getuid only returns a number.
        let user = unsafe { libc::getuid() };
        sockets.extend([paths.data.join(paths::DATA_SOCKET), paths::runtime_socket(Path::new(&format!("/run/user/{user}")), &paths.root)]);
    }
    paths.sock = sockets.into_iter().find(|socket| ipc::has_listener(socket).unwrap_or(false))?;
    Some(paths)
}

#[derive(Deserialize)]
struct WebState {
    web: bool,
    #[serde(default)]
    connected: bool,
    why: Option<String>,
    /// Outer None: an older group, which does not say it. Inner None: it serves no page.
    #[serde(default, deserialize_with = "present")]
    port: Option<Option<u16>>,
}

fn web_state(socket: ipc::Stream) -> Option<WebState> {
    match shim::ask_on(socket, &paths::person(), "web", "", "") {
        Ok(state) => serde_json::from_str(&state).ok(),
        Err(error) if error.kind() == io::ErrorKind::Other => {
            let error = error.to_string();
            let why = if error.starts_with("no command") { "This group runs an older Collab. Restart it on that machine.".into() } else { error };
            Some(WebState { web: false, connected: false, why: Some(why), port: None })
        }
        Err(_) => None,
    }
}

/// Whether `port` is still the Web port of this group. None when the group does not say it before `end`,
/// or when `desktop` is closed.
fn owns(paths: &Paths, port: u16, desktop: &impl AsRawFd, end: Instant) -> Option<bool> {
    let mut socket = ipc::connect_now(&paths.sock).ok()?;
    // For the answer, which the group writes at once. macOS refuses it after the group closed its side.
    socket.set_read_timeout(Some(GROUPS_WAIT)).ok()?;
    shim::send(&mut socket, &paths::person(), "web", "", "").ok()?;
    while poll(&socket, libc::POLLIN, OWNER_RETRY) == 0 {
        if closed(desktop) || Instant::now() >= end {
            return None;
        }
    }
    let state: WebState = serde_json::from_str(&shim::read_answer(socket).ok()?).ok()?;
    Some(state.web && state.port.is_none_or(|own| own == Some(port)))
}

/// Whether the page left. An end of its writing alone is not one: macOS tells that apart only on the side that writes.
fn closed(desktop: &impl AsRawFd) -> bool {
    poll(desktop, libc::POLLOUT, Duration::ZERO) & (libc::POLLHUP | libc::POLLERR) != 0
}

/// What is ready on `stream` within `wait`; 0 for nothing.
fn poll(stream: &impl AsRawFd, events: libc::c_short, wait: Duration) -> libc::c_short {
    let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events, revents: 0 };
    // SAFETY: `fd` is one entry, and the borrowed stream keeps its descriptor open.
    let ready = unsafe { libc::poll(&mut fd, 1, wait.as_millis() as _) };
    if ready > 0 { fd.revents } else { 0 }
}

/// Listens on `/tmp/collab-NAME/s`, in a new folder of the user alone. The
/// first connection gets the value returned here: the desktop then knows
/// that its local port is this `ssh`'s forward.
fn listen_unix(name: &str) -> io::Result<(Relay, String)> {
    // `ssh` needs a short absolute path that the desktop knows beforehand.
    let folder = PathBuf::from(format!("/tmp/collab-{name}"));
    paths::make_private_dir(&folder, false)?;
    let clean_up = clean_up(&folder).inspect_err(|_| _ = std::fs::remove_dir(&folder))?;
    let listener = UnixListener::bind(folder.join("s"))?;
    start_relay(move || listener.accept().map(|(stream, _)| stream), Some(clean_up))
}

fn start_relay<S: RelayStream>(next: impl Fn() -> io::Result<S> + Send + 'static, clean_up: Option<ChildStdin>) -> io::Result<(Relay, String)>
where
    for<'a> &'a S: Read + Write,
{
    let proof = ring::rand::generate::<[u8; 16]>(&ring::rand::SystemRandom::new()).map_err(|_| io::Error::other("Cannot get random bytes."))?;
    let proof = format!("{:032x}", u128::from_be_bytes(proof.expose()));
    let target = Target::default();
    let (picked, value) = (target.clone(), proof.clone());
    thread::Builder::new().name("remote relay".into()).spawn(move || accept(next, &value, &picked))?;
    Ok((Relay { picked: None, target, _clean_up: clean_up }, proof))
}

fn clean_up(folder: &Path) -> io::Result<ChildStdin> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", CLEAN_UP, "sh"]).arg(folder).current_dir("/").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    // A signal to our process group must not end it first.
    crate::platform::proc::own_session(&mut command);
    command.spawn()?.stdin.take().ok_or_else(|| io::Error::other("The clean-up process has no input."))
}

trait RelayStream: AsRawFd + Write + Send + Sync + 'static {
    fn shutdown(&self, how: Shutdown) -> io::Result<()>;
}

impl RelayStream for UnixStream {
    fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        UnixStream::shutdown(self, how)
    }
}

impl RelayStream for TcpStream {
    fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        TcpStream::shutdown(self, how)
    }
}

fn accept<S: RelayStream>(next: impl Fn() -> io::Result<S>, proof: &str, target: &Target)
where
    for<'a> &'a S: Read + Write,
{
    let mut proof = Some(proof);
    loop {
        // Without a free descriptor, accept fails at once each time.
        let Ok(mut stream) = next() else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        if let Some(proof) = proof.take() {
            let _ = stream.write_all(proof.as_bytes());
            continue;
        }
        let target = lock(target).clone();
        if let Some((paths, port)) = target {
            // A failed start closes the connection, and the page connects again.
            let _ = thread::Builder::new().name("remote connection".into()).spawn(move || {
                let group = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
                match still_there(&paths, port, &stream, group.is_ok()) {
                    Some(true) => connect(&stream, &group?),
                    // The end of this process closes the relay. The desktop offers `Reconnect`.
                    Some(false) => std::process::exit(0),
                    None => Ok(()),
                }
            });
        }
    }
}

/// Whether the group still has `port`, or None when nobody needs to know. It is asked after the
/// connection is made and before a byte goes through it: another group or program can have the
/// port by now. A group that starts again on another port has no key of the page any more, so the
/// connection does not follow it. `listens`: something has the port, so a group that does not
/// answer yet gets time to restart.
fn still_there(paths: &Paths, port: u16, desktop: &impl AsRawFd, listens: bool) -> Option<bool> {
    let end = Instant::now() + if listens { OWNER_WAIT } else { GROUPS_WAIT };
    loop {
        if let Some(own) = owns(paths, port, desktop, end) {
            return Some(own);
        }
        if !listens || closed(desktop) {
            return None;
        }
        if Instant::now() >= end {
            return Some(false);
        }
        thread::sleep(OWNER_RETRY);
    }
}

fn connect<S: RelayStream>(desktop: &S, group: &TcpStream) -> io::Result<()>
where
    for<'a> &'a S: Read + Write,
{
    group.set_nodelay(true)?;
    let close = || {
        let _ = desktop.shutdown(Shutdown::Both);
        let _ = group.shutdown(Shutdown::Both);
    };
    thread::scope(|scope| {
        thread::Builder::new().name("remote connection".into()).spawn_scoped(scope, || match shim::relay(&mut &*desktop, &mut &*group) {
            Ok(()) => _ = group.shutdown(Shutdown::Write),
            Err(_) => close(),
        })?;
        match shim::relay(&mut &*group, &mut &*desktop) {
            Ok(()) => _ = desktop.shutdown(Shutdown::Write),
            Err(_) => close(),
        }
        Ok(())
    })
}

/// One small request and its answer: two relayed events. With
/// `COLLAB_BENCH_DIRECT` it goes to the group's port without the relay.
#[cfg(test)]
#[test]
#[ignore = "measure with perf stat on a pinned core"]
fn relay_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    fn ask(mut stream: impl Read + Write) {
        let loops: usize = std::env::var("COLLAB_BENCH_LOOPS").map_or(1, |n| n.parse().unwrap());
        let mut message = [7; 1024];
        // the buffers of the relay are for the connection, not for a message
        stream.write_all(&message).unwrap();
        stream.read_exact(&mut message).unwrap();
        let (allocs, bytes, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
        for _ in 0..loops {
            stream.write_all(&message).unwrap();
            stream.read_exact(&mut message).unwrap();
        }
        let took = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    }
    let group = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = group.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = group.accept().unwrap();
        stream.set_nodelay(true).unwrap();
        let mut message = [0; 1024];
        while stream.read_exact(&mut message).is_ok() {
            stream.write_all(&message).unwrap();
        }
    });
    if std::env::var_os("COLLAB_BENCH_DIRECT").is_some() {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_nodelay(true).unwrap();
        ask(stream);
    } else {
        let (desktop, far) = UnixStream::pair().unwrap();
        let relay = thread::spawn(move || connect(&far, &TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()).unwrap());
        ask(desktop);
        relay.join().unwrap();
    }
    server.join().unwrap();
}

/// The desktop finds a group that still starts. Its connection then goes on
/// with the same group on the same port when that runs.
#[cfg(test)]
#[test]
fn a_starting_group_is_listed_opened_and_kept() {
    use crate::app::session::stage::tests::{GIT, Kite, PAGE, until};
    // A member that runs this test asks its own made-up group.
    // SAFETY: no other thread of this process reads the environment yet.
    unsafe { std::env::remove_var("COLLAB_MEMBER") };
    let kite = Kite::new();
    kite.open(PAGE);
    let served = kite.serve_to_the_step();
    until("the page is served", || kite.port().is_some());
    let mut remote = Remote::default();
    let mut ask = |request: Value| remote.answer(request.to_string().as_bytes()).unwrap();
    let id = id(&kite.paths);
    let name = id.repeat(2);
    let starting = ask(json!({ "v": PROTOCOL, "do": "groups" }));
    assert_eq!(starting["groups"], json!([{ "id": id, "folder": kite.paths.root, "web": true, "connected": false, "why": null }]));
    ask(json!({ "v": PROTOCOL, "do": "listen", "name": name }));
    let code = |answer: Value| assert_eq!(answer["code"].as_str().unwrap().len(), 6);
    code(ask(json!({ "v": PROTOCOL, "do": "open", "id": id })));

    let port = kite.port().unwrap();
    let (desktop, _page) = UnixStream::pair().unwrap();
    let same = || assert_eq!(still_there(&kite.paths, port, &desktop, true), Some(true));
    same();
    assert!(!kite.runs());
    kite.open(GIT);
    until("the group runs", || {
        same();
        kite.runs()
    });
    same();
    assert_eq!(kite.port(), Some(port));
    assert_eq!(ask(json!({ "v": PROTOCOL, "do": "groups", "id": id })), starting);
    code(ask(json!({ "v": PROTOCOL, "do": "open", "id": id })));
    served.stop().unwrap();
}
