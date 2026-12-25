//! The loopback web endpoint. The network never runs an SDK session on the app thread.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use tern_sdk::term::Terminal;

use crate::harness::sign_in;

mod assets;
mod attachment;
mod auth;
mod failure;
mod preview;
mod project_files;
mod restart;
mod save;
mod terminal;
#[cfg(test)]
pub(crate) mod tests;
mod tree;
mod wire;

pub use assets::Assets;
pub(crate) use assets::project_name;
use auth::{Auth, Credential, Pair, hex, unhex};
pub use failure::Cause;
pub use project_files::{FileOperation, ProjectFiles, Reply as FileReply};
pub use restart::{RestartGuard, RestartState, take_restart};
use terminal::{Peer, Wake};
pub use wire::{AllowedOrigin, address};
use wire::{BINARY, CLOSE, Frame, IO_TICK, PING, PONG, TEXT};

const REPLACED: u16 = 4000;
const ENDED: u16 = 4001;
const RESTART: u16 = 4002;
const INVALID: u16 = 4003;
const REFUSED: u16 = 4004;
const AUTH_LIMIT: usize = 1024;
const WAITING_LIMIT: usize = 8;
const THREAD_LIMIT: usize = 24;
const HELLO_LIMIT: usize = 16384;
const HELLO_TIME: Duration = Duration::from_secs(5);

/// Implemented by the app's screen inbox. Its calls are nonblocking.
pub trait Inbox: Send + Sync + 'static {
    fn reserve(&self) -> u64;
    fn attach(&self, generation: u64, terminal: Box<dyn Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool;
    /// The group does not run yet: no request with a body is served.
    fn starting(&self) -> bool {
        false
    }
}

struct State {
    auth: Auth,
    assets: Arc<Assets>,
    waiting: VecDeque<(u64, TcpStream)>,
    active: Option<Active>,
    stopped: bool,
    ending: Option<u16>,
}

struct Active {
    id: u64,
    peer: Arc<Peer>,
    attachment: Option<attachment::Tab>,
}

struct Shared {
    state: Mutex<State>,
    inbox: Arc<dyn Inbox>,
    attachments: Option<PathBuf>,
    /// The group's data folder, where `/rename` keeps the session's name.
    data: Option<PathBuf>,
    /// The project folder as given, which names the page and the installed app.
    folder: PathBuf,
    allowed: Option<AllowedOrigin>,
    /// The project folder, canonical, that /files and /file serve; none when it cannot be resolved.
    root: Option<PathBuf>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call under the same lock that checks the current credential.
    fn open(&self, state: &mut State, id: u64, peer: Arc<Peer>, host: &str, files: FileAccess, reply: &mut serde_json::Value) -> io::Result<u64> {
        let attachment = attachment::Tab::new(host, files.upload && self.attachments.is_some(), files.preview, files.tree && self.root.is_some(), reply)?;
        reply["latency"] = true.into();
        if let Some(old) = state.active.replace(Active { id, peer, attachment }) {
            old.peer.close(REPLACED);
        }
        let generation = self.inbox.reserve();
        state.waiting.retain(|(n, _)| *n != id);
        Ok(generation)
    }

    fn close(&self, code: u16) {
        let mut state = self.lock();
        state.stopped = true;
        for (_, stream) in state.waiting.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(active) = state.active.take() {
            active.peer.finish(code);
        }
    }
}

/// The group's last port, in its data folder: the port number only.
const PORT_FILE: &str = "web-port";

/// Binds the chosen port, else the group's last port, else a new one; the
/// port is kept for the next start. A browser keeps a site's notification
/// permission and storage per address and port.
fn bind_saved(data: Option<&Path>, chosen: Option<u16>) -> io::Result<TcpListener> {
    let file = data.map(|data| data.join(PORT_FILE));
    if let Some(port) = chosen {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).map_err(|e| port_error(port, e))?;
        if let Some(file) = file {
            let _ = fs::write(file, port.to_string());
        }
        return Ok(listener);
    }
    let saved = file.as_ref().and_then(|file| fs::read_to_string(file).ok()).and_then(|text| text.trim().parse::<u16>().ok()).filter(|&port| port != 0);
    if let Some(port) = saved
        && let Ok(listener) = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
    {
        return Ok(listener);
    }
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
    if let Some(file) = file {
        // a later start on a new port is all that is lost
        let _ = fs::write(file, listener.local_addr()?.port().to_string());
    }
    Ok(listener)
}

/// Only a port in use says so: a refused low port names the system's reason.
fn port_error(port: u16, e: io::Error) -> io::Error {
    match e.kind() {
        kind @ io::ErrorKind::AddrInUse => Cause::PortInUse(port).error(kind, Cause::PortInUse(port).next()),
        kind => Cause::Port(port).error(kind, format!("Cannot use port {port}: {e}. Choose another port with --port.")),
    }
}

pub struct Server {
    listener: Arc<TcpListener>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(assets: Assets, inbox: Arc<dyn Inbox>, data: Option<&Path>, root: &Path) -> io::Result<Self> {
        Self::start_with_origin(assets, inbox, data, root, None, None)
    }

    /// `port` is the person's `--port`: bound as given, with no other port.
    pub fn start_with_origin(
        assets: Assets,
        inbox: Arc<dyn Inbox>,
        data: Option<&Path>,
        root: &Path,
        allowed: Option<AllowedOrigin>,
        port: Option<u16>,
    ) -> io::Result<Self> {
        let listener = bind_saved(data, port)?;
        Self::listen(listener, None, assets, inbox, data, root, allowed)
    }

    fn listen(
        listener: TcpListener,
        credential: Option<Credential>,
        assets: Assets,
        inbox: Arc<dyn Inbox>,
        data: Option<&Path>,
        root: &Path,
        allowed: Option<AllowedOrigin>,
    ) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        // Accept on the handle that was set to nonblocking, not a duplicate.
        let listener = Arc::new(listener);
        let incoming = Arc::clone(&listener);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                auth: Auth::new(credential),
                assets: Arc::new(assets),
                waiting: VecDeque::new(),
                active: None,
                stopped: false,
                ending: None,
            }),
            inbox,
            attachments: data.map(attachment::prepare).transpose()?,
            data: data.map(Path::to_owned),
            folder: root.to_owned(),
            allowed,
            root: root.canonicalize().ok(),
        });
        let worker = shared.clone();
        let thread = thread::Builder::new().name("web accept".into()).spawn(move || accept(&incoming, &worker))?;
        Ok(Self { listener, shared, thread: Some(thread) })
    }

    pub fn port(&self) -> io::Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    /// Show the result only on the local person's screen, or give it to their
    /// program that asked on the group's socket. Never put it in a TSP recording.
    pub fn pairing_code(&self) -> io::Result<String> {
        let mut state = self.shared.lock();
        if state.stopped || state.ending.is_some() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        state.auth.issue(Instant::now())
    }

    /// Whether a paired page is open: a new pairing takes its place.
    pub fn connected(&self) -> bool {
        self.shared.lock().active.is_some()
    }

    /// True while the most recently issued code can still be accepted.
    pub fn pairing_code_pending(&self) -> bool {
        let state = self.shared.lock();
        !state.stopped && state.auth.code_pending(Instant::now())
    }

    /// Refuse new screens. Let the current SDK session write its last view
    /// before dropping the terminal with the group's reason.
    pub(crate) fn group_closing(&self, restart: bool) {
        let mut state = self.shared.lock();
        let code = *state.ending.get_or_insert(if restart { RESTART } else { ENDED });
        if let Some(active) = &mut state.active {
            active.attachment.take();
            active.peer.group_closing(code);
        }
    }

    pub(crate) fn stop_attachment(&self) {
        if let Some(active) = &mut self.shared.lock().active
            && let Some(tab) = &mut active.attachment
            && tab.ready
        {
            tab.cancel();
            if tab.upload_enabled() {
                let _ = active.peer.send(TEXT, br#"{"t":"attachment_stopped"}"#);
            }
        }
    }

    pub(crate) fn is_attachment(&self, path: &Path) -> bool {
        self.shared.attachments.as_deref().is_some_and(|dir| attachment::recognized(dir, path))
    }

    /// A new package keeps the port and credential. A validated reconnect sees
    /// the new page hash and can reload without restarting the group.
    pub fn replace_assets(&self, assets: Assets) -> bool {
        let mut state = self.shared.lock();
        if state.stopped || state.assets.page == assets.page {
            return false;
        }
        state.assets = Arc::new(assets);
        for (_, stream) in state.waiting.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(active) = state.active.take() {
            active.peer.close(RESTART);
            self.shared.inbox.reserve();
        }
        true
    }

    fn stop(&mut self, code: u16) {
        if let Some(thread) = self.thread.take() {
            #[cfg(all(windows, test))]
            eprintln!("web server: close peers");
            self.shared.close(code);
            thread.thread().unpark();
            #[cfg(all(windows, test))]
            eprintln!("web server: wait for listener");
            let _ = thread.join();
            #[cfg(all(windows, test))]
            eprintln!("web server: listener stopped");
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop(ENDED);
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
    let mut next = 0u64;
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !shared.lock().stopped {
        workers.retain(|worker| !worker.is_finished());
        let socket = match listener.accept() {
            Ok((socket, _)) => socket,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(25));
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                shared.close(ENDED);
                break;
            }
        };
        if workers.len() >= THREAD_LIMIT
            || socket.set_nonblocking(false).is_err()
            || socket.set_read_timeout(Some(IO_TICK)).is_err()
            || socket.set_write_timeout(Some(IO_TICK)).is_err()
            || socket.set_nodelay(true).is_err()
        {
            continue;
        }
        let Ok(control) = socket.try_clone() else { continue };
        next = next.wrapping_add(1);
        let id = next;
        {
            let mut state = shared.lock();
            if state.stopped {
                break;
            }
            if state.waiting.len() >= WAITING_LIMIT
                && let Some((_, old)) = state.waiting.pop_front()
            {
                let _ = old.shutdown(Shutdown::Both);
            }
            state.waiting.push_back((id, control));
        }
        let connection = shared.clone();
        if let Ok(worker) = thread::Builder::new().name("web read".into()).spawn(move || {
            let _ = handle(socket, &connection, id);
            let mut state = connection.lock();
            state.waiting.retain(|(n, _)| *n != id);
            if state.active.as_ref().is_some_and(|active| active.id == id) {
                state.active.take();
            }
        }) {
            workers.push(worker);
        } else {
            shared.lock().waiting.retain(|(n, _)| *n != id);
        }
    }
    #[cfg(all(windows, test))]
    eprintln!("web listener: wait for {} connections", workers.len());
    for worker in workers {
        let _ = worker.join();
    }
}

fn handle(socket: TcpStream, shared: &Shared, id: u64) -> io::Result<()> {
    let mut input = BufReader::new(socket);
    let request = match wire::read_request(&mut input, shared.allowed.as_ref()) {
        Ok(request) => request,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return wire::response(input.get_mut(), "400 Bad Request", "text/plain; charset=utf-8", wire::Site::LOOPBACK, error.to_string().as_bytes());
        }
        Err(_) => return wire::response(input.get_mut(), "400 Bad Request", "text/plain; charset=utf-8", wire::Site::LOOPBACK, b"Invalid local request."),
    };
    if let Err(error) = request.check_https_request() {
        return wire::response(input.get_mut(), "403 Forbidden", "text/plain; charset=utf-8", request.site(), error.to_string().as_bytes());
    }
    if let Some(length) = request.body_length {
        return match request.path.as_str() {
            _ if shared.inbox.starting() => attachment::reject(&mut input, &request, "403 Forbidden", "starting"),
            "/attachment" => attachment::receive(&mut input, shared, id, &request, length),
            "/files" => tree::receive(&mut input, shared, id, &request, length, true),
            "/file" => tree::receive(&mut input, shared, id, &request, length, false),
            "/file-save" => save::receive(&mut input, shared, id, &request, length),
            _ => preview::receive(&mut input, shared, id, &request, length),
        };
    }
    if wire::loopback_host(&request.host)
        && let Some((sign_in::WAIT, query)) = request.path.split_once('?')
        && let Some(listening) = sign_in::Listening::start(query)
    {
        return hold_sign_in(&mut input, shared, id, &listening);
    }
    let assets = shared.lock().assets.clone();
    if request.path != "/live" {
        // Before pairing, only a loopback address tells the project's name.
        let name = |given: Option<&str>| if wire::loopback_host(&request.host) { assets::app_name(given, &shared.folder) } else { assets::APP_NAME.into() };
        if request.path == assets::INSTALL_MANIFEST {
            if let Some(body) = assets.install_manifest(&name(None)) {
                return wire::response(input.get_mut(), "200 OK", assets::MANIFEST_MIME, request.site(), &body);
            }
        } else if let Some((mime, bytes)) = assets.serve(&request.path) {
            if matches!(request.path.as_str(), "/" | "/live.html") {
                let given = shared.data.as_deref().and_then(crate::platform::paths::session_name);
                let body = assets::live_page(bytes, &name(given.as_deref()), &name(None));
                return wire::response(input.get_mut(), "200 OK", mime, request.site(), &body);
            }
            return wire::response(input.get_mut(), "200 OK", mime, request.site(), bytes);
        } else if request.path == "/favicon.ico" {
            return wire::response(input.get_mut(), "204 No Content", "image/svg+xml", request.site(), b"");
        }
        return wire::response(input.get_mut(), "404 Not Found", "text/plain; charset=utf-8", request.site(), b"Not found.");
    }
    if let Err(e) = request.upgrade(input.get_mut()) {
        if e.kind() == io::ErrorKind::InvalidData {
            return wire::response(input.get_mut(), "403 Forbidden", "text/plain; charset=utf-8", request.site(), e.to_string().as_bytes());
        }
        return Err(e);
    }
    let peer = Peer::new()?;
    let (generation, reply) = match authenticate(&mut input, &request.host, shared, &assets, id, &peer) {
        Ok(Some(accepted)) => accepted,
        Ok(None) => {
            wire::finish(input.get_ref(), wire::CLOSE_WAIT);
            return Ok(());
        }
        Err(e) => {
            if e.kind() == io::ErrorKind::InvalidData {
                let _ = wire::write_frame(input.get_mut(), CLOSE, &INVALID.to_be_bytes());
                wire::finish(input.get_ref(), wire::CLOSE_WAIT);
            }
            return Err(e);
        }
    };
    let reply = serde_json::to_vec(&reply)?;
    let socket = input.get_ref().try_clone()?;
    let writer = peer.clone();
    let worker = thread::Builder::new().name("web write".into()).spawn(move || writer.write_to(socket))?;
    let result = peer.send(TEXT, &reply).and_then(|()| session(&mut input, shared, id, generation, &peer));
    if !peer.is_closed() {
        peer.close(if result.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::InvalidData) { INVALID } else { 1000 });
    }
    #[cfg(all(windows, test))]
    eprintln!("web connection {id}: wait for writer");
    let _ = worker.join();
    #[cfg(all(windows, test))]
    eprintln!("web connection {id}: writer stopped");
    result
}

/// Answer Collab Desktop, then keep the connection until the sign-in ends or
/// Desktop stops listening. The next request on it brings the return; any
/// other one ends the connection, and the sign-in still waits for a paste.
fn hold_sign_in(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, listening: &sign_in::Listening) -> io::Result<()> {
    // `wire::response` says that the connection closes.
    input.get_mut().write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Length: 0\r\n\r\n")?;
    // New connections must not push this one out.
    shared.lock().waiting.retain(|(n, _)| *n != id);
    while !listening.ended() && !shared.lock().stopped {
        match input.fill_buf() {
            Ok([]) => break,
            Ok(_) => {
                // Only a loopback address, as for the first request.
                let request = wire::read_request(input, None)?;
                if let Some((sign_in::CALLBACK, query)) = request.path.split_once('?')
                    && let Some(response) = listening.deliver(query)
                {
                    input.get_mut().write_all(&response)?;
                }
                break;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

struct FileAccess {
    upload: bool,
    preview: bool,
    tree: bool,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
enum ProofMessage {
    Code {
        code: String,
        #[serde(default)]
        attachments: bool,
        #[serde(default)]
        image_preview: bool,
        #[serde(default)]
        files: bool,
    },
    Resume {
        c: String,
        #[serde(default)]
        attachments: bool,
        #[serde(default)]
        image_preview: bool,
        #[serde(default)]
        files: bool,
    },
    Answer {
        mac: String,
    },
}

fn control(input: &mut BufReader<TcpStream>, value: serde_json::Value) -> io::Result<()> {
    wire::write_frame(input.get_mut(), TEXT, &serde_json::to_vec(&value)?)
}

fn closing_reply<T>(input: &mut BufReader<TcpStream>, code: u16) -> io::Result<Option<T>> {
    wire::write_frame(input.get_mut(), CLOSE, &code.to_be_bytes())?;
    Ok(None)
}

fn proof_message(input: &mut BufReader<TcpStream>, shared: &Shared, until: Instant) -> io::Result<Option<ProofMessage>> {
    while Instant::now() < until {
        let ending = shared.lock().ending;
        if let Some(code) = ending {
            return closing_reply(input, code);
        }
        let Some(Frame { opcode, data }) = wire::read_frame(input, AUTH_LIMIT, until)? else { continue };
        if Instant::now() >= until {
            break;
        }
        match opcode {
            TEXT => return serde_json::from_slice(&data).map(Some).map_err(|_| wire::invalid("Invalid web handshake message.")),
            CLOSE => {
                wire::write_frame(input.get_mut(), CLOSE, &data)?;
                return Ok(None);
            }
            PING => wire::write_frame(input.get_mut(), PONG, &data)?,
            PONG => {}
            _ => return Err(wire::invalid("Expected a web handshake message.")),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn authenticate(
    input: &mut BufReader<TcpStream>,
    host: &str,
    shared: &Shared,
    assets: &Assets,
    id: u64,
    peer: &Arc<Peer>,
) -> io::Result<Option<(u64, serde_json::Value)>> {
    control(
        input,
        json!({ "t": "hello", "page": assets.hash(), "attachments": shared.attachments.is_some(), "image_preview": true, "files": shared.root.is_some() }),
    )?;
    let until = Instant::now() + Duration::from_secs(180);
    while let Some(message) = proof_message(input, shared, until)? {
        match message {
            ProofMessage::Code { code, attachments, image_preview, files: tree } => {
                if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(wire::invalid("Invalid local pairing code format."));
                }
                let result = {
                    let mut state = shared.lock();
                    if let Some(code) = state.ending {
                        drop(state);
                        return closing_reply(input, code);
                    }
                    if state.stopped || !state.waiting.iter().any(|(n, _)| *n == id) {
                        return Ok(None);
                    }
                    match state.auth.pair(&code, host, Instant::now())? {
                        Pair::Open(key) => {
                            let mut reply = json!({ "t": "open", "key": hex(&key) });
                            let files = FileAccess { upload: attachments, preview: image_preview, tree };
                            let generation = shared.open(&mut state, id, peer.clone(), host, files, &mut reply)?;
                            return Ok(Some((generation, reply)));
                        }
                        Pair::Wrong(left) => json!({ "t": "no", "why": "wrong", "left": left }),
                        Pair::Expired => json!({ "t": "no", "why": "expired" }),
                    }
                };
                control(input, result)?;
            }
            ProofMessage::Resume { c, attachments, image_preview, files: tree } => {
                let Some(c) = unhex(&c) else {
                    return Err(wire::invalid("Invalid local proof nonce."));
                };
                let proof = shared.lock().auth.prove(c, host, &assets.page, Instant::now())?;
                if let Some(proof) = proof {
                    control(input, json!({ "t": "proof", "s": hex(&proof.s), "mac": proof.mac }))?;
                    let deadline = proof.until.min(until);
                    let mac = match proof_message(input, shared, deadline)? {
                        None => return Ok(None),
                        Some(ProofMessage::Answer { mac }) => unhex(&mac).ok_or_else(|| wire::invalid("Invalid local proof answer."))?,
                        Some(_) => return Err(wire::invalid("Expected a proof answer.")),
                    };
                    let mut state = shared.lock();
                    if let Some(code) = state.ending {
                        drop(state);
                        return closing_reply(input, code);
                    }
                    if state.stopped || !state.waiting.iter().any(|(n, _)| *n == id) {
                        return Ok(None);
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if state.auth.answer(proof, &mac, host, &assets.page, now) {
                        let mut reply = json!({ "t": "open" });
                        let files = FileAccess { upload: attachments, preview: image_preview, tree };
                        let generation = shared.open(&mut state, id, peer.clone(), host, files, &mut reply)?;
                        return Ok(Some((generation, reply)));
                    }
                }
                wire::write_frame(input.get_mut(), CLOSE, &REFUSED.to_be_bytes())?;
                return Ok(None);
            }
            ProofMessage::Answer { .. } => return Err(wire::invalid("Unexpected proof answer.")),
        }
    }
    Ok(None)
}

fn first_hello(data: &[u8]) -> bool {
    let body = data.strip_prefix(b"\x1b_tsp;r;").and_then(|packet| packet.strip_suffix(b"\x1b\\"));
    body.and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
        .is_some_and(|hello| hello["r"] == "hello" && hello["v"] == 1 && hello["term"] == "collab-web")
}

fn session(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, generation: u64, peer: &Arc<Peer>) -> io::Result<()> {
    let until = Instant::now() + HELLO_TIME;
    loop {
        if peer.is_closed() {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let Some(frame) = wire::read_frame(input, HELLO_LIMIT, until)? else { continue };
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match frame.opcode {
            BINARY if first_hello(&frame.data) => {
                if !peer.receive(frame.data) {
                    return Ok(());
                }
                let (terminal, wake): (Box<dyn Terminal + Send>, Wake) = peer.terminal();
                let mut state = shared.lock();
                if let Some(code) = state.ending {
                    peer.finish(code);
                    return Ok(());
                }
                if !shared.inbox.attach(generation, terminal, wake) {
                    peer.close(REPLACED);
                    return Ok(());
                }
                if let Some(active) = state.active.as_mut().filter(|active| active.id == id)
                    && let Some(tab) = &mut active.attachment
                {
                    tab.ready = true;
                }
                break;
            }
            CLOSE => return Ok(()),
            PING => peer.send(PONG, &frame.data)?,
            PONG => {}
            _ => return Err(wire::invalid("The first web terminal frame must be a TSP hello.")),
        }
    }
    let mut ping = Instant::now() + Duration::from_secs(30);
    let mut until = Instant::now() + Duration::from_secs(90);
    while !peer.is_closed() {
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        if now >= ping {
            peer.send(PING, &[])?;
            ping = now + Duration::from_secs(30);
        }
        let Some(frame) = wire::read_live_frame(input, until)? else { continue };
        match frame.opcode {
            BINARY => {
                if !peer.receive(frame.data) {
                    return Ok(());
                }
            }
            TEXT if wire::latency_probe(&frame.data) => peer.send(TEXT, &frame.data)?,
            CLOSE => return Ok(()),
            PING => peer.send(PONG, &frame.data)?,
            PONG => until = Instant::now() + Duration::from_secs(90),
            _ => return Err(wire::invalid("Expected terminal bytes.")),
        }
    }
    Ok(())
}
