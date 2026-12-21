// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! A member's HTTP, the OpenAI member's and MCP's: one POST a connection, over rustls
//! on ring with Mozilla's roots, on the member's own thread with no
//! runtime. A read waits at most `TICK`, so /stop or a stalled answer is
//! seen at once; an answer is read a line at a time, through its chunks.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The longest a read waits before /stop and the idle time are looked at.
const TICK: Duration = Duration::from_millis(100);
/// The longest a connect, or a write that moves nothing, may take.
const CONNECT: Duration = Duration::from_secs(15);
/// The byte limit for the whole response head and for a body line.
const LINE_MAX: usize = 1 << 20;
const HEAD_TOO_LONG: &str = "the answer's head is too long";

#[derive(Debug)]
pub enum Error {
    /// /stop was set.
    Stopped,
    /// Nothing came for the idle time.
    Idle,
    /// The request's time in all ran out.
    Late,
    Io(io::Error),
    /// A status not 2xx, with the start of its body.
    Status(u16, String),
    /// The answer was not HTTP as this reads it.
    Bad(&'static str),
    /// The model's service said the response failed.
    Failed(String),
    /// The plan service supplied a known refusal code.
    PlanRefused {
        limited: bool,
        message: String,
    },
    /// The harness spent the request's retry budget.
    RetryExhausted(String),
    /// The model refused the request: it is longer than its context window.
    Full,
    /// Encrypted reasoning from another credential could not be read.
    EncryptedReasoning,
    /// The service refused an image. The index, if known, is in the wire input.
    InvalidImage(Option<usize>),
    /// The ChatGPT plan refused an image capability at this wire index.
    ImageCapability(usize),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Stopped => f.write_str("stopped"),
            Error::Idle => f.write_str("the model's service sent nothing for too long"),
            Error::Late => f.write_str("the request took too long"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Status(code, body) => write!(f, "HTTP {code}: {body}"),
            Error::Bad(what) => f.write_str(what),
            Error::Failed(msg) | Error::RetryExhausted(msg) => f.write_str(msg),
            Error::PlanRefused { message, .. } => f.write_str(message),
            Error::Full => f.write_str("the conversation is longer than the model's context window"),
            Error::EncryptedReasoning => f.write_str("OpenAI rejected encrypted reasoning in this conversation"),
            Error::InvalidImage(_) => f.write_str("HTTP 400: OpenAI rejected an image in this request"),
            Error::ImageCapability(_) => f.write_str("HTTP 400: the ChatGPT plan does not support this image"),
        }
    }
}

enum Conn<'a> {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TlsSocket<'a>>>),
}

impl Conn<'_> {
    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => &s.sock.socket,
        }
    }
}

impl Read for Conn<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// rustls may read many pieces of a record before it returns to the caller.
/// Check between socket operations, even when each piece arrives in time.
struct TlsSocket<'a> {
    socket: TcpStream,
    stop: &'a AtomicBool,
    until: Option<Instant>,
}

impl TlsSocket<'_> {
    fn check(&self) -> io::Result<()> {
        // Return an error rustls does not retry. The caller's clock maps it
        // back to Stopped or Late, as it does for a socket timeout.
        check_time(self.stop, self.until).map_err(|_| io::ErrorKind::TimedOut.into())
    }
}

impl Read for TlsSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        self.socket.read(buf)
    }
}

impl Write for TlsSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.socket.write(buf)
    }

    fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        self.check()?;
        self.socket.write_vectored(bufs)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn check_time(stop: &AtomicBool, until: Option<Instant>) -> Result<(), Error> {
    if stop.load(Ordering::Relaxed) {
        Err(Error::Stopped)
    } else if until.is_some_and(|u| Instant::now() >= u) {
        Err(Error::Late)
    } else {
        Ok(())
    }
}

/// When a read that timed out is tried again: not once /stop is set, nor
/// after nothing came for `idle`, nor past `until`.
struct Clock<'a> {
    stop: &'a AtomicBool,
    idle: Duration,
    heard: Instant,
    until: Option<Instant>,
}

impl Clock<'_> {
    /// `Error::Stopped` once /stop is set, `Error::Late` past `until`.
    fn check(&self) -> Result<(), Error> {
        check_time(self.stop, self.until)
    }

    fn again(&self, e: io::Error) -> Result<(), Error> {
        match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                self.check()?;
                if self.heard.elapsed() >= self.idle { Err(Error::Idle) } else { Ok(()) }
            }
            io::ErrorKind::Interrupted => Ok(()),
            _ => Err(Error::Io(e)),
        }
    }
}

/// How the body's end is known.
enum Framing {
    Length(u64),
    /// Bytes left of the chunk read now; `None` once the last was read.
    Chunked(Option<u64>),
    Close,
}

/// An answer, its body read a line at a time.
pub struct Response<'a> {
    pub status: u16,
    /// The headers `post` was asked to keep that came, by their name there.
    headers: Vec<(&'static str, String)>,
    r: BufReader<Conn<'a>>,
    framing: Framing,
    clock: Clock<'a>,
    /// A chunk's size line, read into.
    size: Vec<u8>,
}

/// One TLS setup for every connection: ring, Mozilla's roots.
fn tls() -> Result<Arc<rustls::ClientConfig>, Error> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    // deprecated as it has no post-quantum key exchange; aws-lc-rs, which
    // has, builds C on each target and is far bigger
    #[allow(deprecated)]
    let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(c)).clone())
}

/// `url`'s parts: whether it is https, host:port as the Host header has it,
/// host, port and path. An IPv6 host is in brackets, and its host has
/// none; one with a user name is refused, as it could hide the host. A
/// space or a control character is refused too: the path goes into the
/// request line as it is.
pub fn split(url: &str) -> Result<(bool, &str, &str, u16, &str), Error> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::Bad("a url with a space or a control character"));
    }
    let (tls, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return Err(Error::Bad("not an http or https url")),
    };
    let (authority, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
    if authority.contains('@') {
        return Err(Error::Bad("a url with a user name"));
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => v6
            .split_once(']')
            .and_then(|(h, p)| match p.strip_prefix(':') {
                Some(port) => Some((h, Some(port))),
                None => p.is_empty().then_some((h, None)),
            })
            .ok_or(Error::Bad("a url's IPv6 host is not in brackets"))?,
        None => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let port = match port {
        Some(p) => p.parse().map_err(|_| Error::Bad("a url's port is not a number"))?,
        None => {
            if tls {
                443
            } else {
                80
            }
        }
    };
    if host.is_empty() {
        return Err(Error::Bad("a url with no host"));
    }
    Ok((tls, authority, host, port, path))
}

/// POSTs `body` as JSON to `url` with `headers`, and reads the answer's
/// head, keeping the headers named in `keep`; its body is the
/// `Response`'s to read. Waits until /stop or `idle` with nothing heard.
pub fn post<'a>(url: &str, headers: &[(&str, &str)], body: &[u8], keep: &[&'static str], stop: &'a AtomicBool, idle: Duration) -> Result<Response<'a>, Error> {
    send("POST", Some("application/json"), url, headers, body, keep, stop, idle, None)
}

/// `post`, and its answer's reads, ended as `Error::Late` at `until`.
#[allow(clippy::too_many_arguments)]
pub fn post_until<'a>(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    keep: &[&'static str],
    stop: &'a AtomicBool,
    idle: Duration,
    until: Instant,
) -> Result<Response<'a>, Error> {
    send("POST", Some("application/json"), url, headers, body, keep, stop, idle, Some(until))
}

/// Who sends a request: collab, by its version.
pub const USER_AGENT: &str = concat!("collab/", env!("CARGO_PKG_VERSION"));

/// POSTs `body` as a form, an OAuth endpoint's, as `post`.
pub fn post_form<'a>(url: &str, body: &[u8], stop: &'a AtomicBool, idle: Duration) -> Result<Response<'a>, Error> {
    send("POST", Some("application/x-www-form-urlencoded"), url, &[("User-Agent", USER_AGENT)], body, &[], stop, idle, None)
}

/// GETs `url` with `headers`, as `post`.
pub fn get<'a>(url: &str, headers: &[(&str, &str)], stop: &'a AtomicBool, idle: Duration) -> Result<Response<'a>, Error> {
    let mut all = vec![("User-Agent", USER_AGENT)];
    all.extend_from_slice(headers);
    send("GET", None, url, &all, &[], &[], stop, idle, None)
}

/// The most lookups and connects that run at once in the process: a
/// stopped one runs on until its host answers or `CONNECT`, so stops one
/// after another do not pile them up.
const CONNECTING_MAX: usize = 4;
static CONNECTING: Connections = Connections::new(CONNECTING_MAX);

#[derive(Clone, PartialEq)]
enum ConnectOwner {
    Cli,
    Project(crate::platform::log::ScopeId),
    App,
}

struct Connections {
    max: usize,
    state: Mutex<Connecting>,
    changed: Condvar,
}

struct Connecting {
    next: u64,
    waiting: VecDeque<(u64, ConnectOwner)>,
    running: Vec<(u64, ConnectOwner)>,
}

impl Connections {
    const fn new(max: usize) -> Self {
        Self { max, state: Mutex::new(Connecting { next: 0, waiting: VecDeque::new(), running: Vec::new() }), changed: Condvar::new() }
    }

    fn take(&'static self, owner: ConnectOwner, clock: &Clock) -> Result<Place, Error> {
        clock.check()?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ticket = state.next;
        state.next = state.next.wrapping_add(1);
        state.waiting.push_back((ticket, owner.clone()));
        loop {
            if let Err(e) = clock.check() {
                state.waiting.retain(|&(id, _)| id != ticket);
                self.changed.notify_all();
                return Err(e);
            }
            let eligible =
                |candidate: &ConnectOwner| *candidate == ConnectOwner::Cli || state.running.iter().filter(|(_, owner)| owner == candidate).count() < 2;
            if state.running.len() < self.max && state.waiting.iter().find(|(_, owner)| eligible(owner)).is_some_and(|&(id, _)| id == ticket) {
                // This project used its turn. Give other already waiting projects
                // the next free place before its remaining requests.
                state.waiting.retain(|&(id, _)| id != ticket);
                state.waiting.make_contiguous().sort_by_key(|(_, waiting_owner)| *waiting_owner == owner);
                state.running.push((ticket, owner));
                self.changed.notify_all();
                return Ok(Place(self, ticket));
            }
            (state, _) = self.changed.wait_timeout(state, TICK).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// A connection to the host, looked up and made on a thread of its own:
/// neither reads /stop, so the wait for them does.
fn connect(host: &str, port: u16, clock: &Clock) -> Result<TcpStream, Error> {
    connect_on(host, port, clock, &CONNECTING, connect_owner(), open)
}

fn connect_owner() -> ConnectOwner {
    match crate::platform::run::get().mode {
        crate::platform::run::Mode::Cli => ConnectOwner::Cli,
        _ => crate::platform::log::scope_id().map_or(ConnectOwner::App, ConnectOwner::Project),
    }
}

/// One connection worker's place, given back after its system call ends.
struct Place(&'static Connections, u64);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner).running.retain(|&(id, _)| id != self.1);
        self.0.changed.notify_all();
    }
}

/// Sets its flag when dropped: the wait for the connection is over.
struct Left(Arc<AtomicBool>);

impl Drop for Left {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// `connect` with a limited number of workers: the next waits for a
/// place, as /stop allows. A thread left by its wait tries no further
/// address, ends and gives its place back.
fn connect_on(
    host: &str,
    port: u16,
    clock: &Clock,
    pool: &'static Connections,
    owner: ConnectOwner,
    open: impl FnOnce(&str, u16, &AtomicBool) -> Result<TcpStream, Error> + Send + 'static,
) -> Result<TcpStream, Error> {
    let place = pool.take(owner, clock)?;
    clock.check()?;
    let left = Left(Arc::new(AtomicBool::new(false)));
    let (tx, rx) = mpsc::sync_channel(1);
    let (host, gone) = (host.to_owned(), left.0.clone());
    std::thread::Builder::new().name("collab-connect".into()).spawn(move || {
        let _place = place;
        if !gone.load(Ordering::Acquire) {
            let result = open(&host, port, &gone);
            if !gone.load(Ordering::Acquire) {
                let _ = tx.send(result);
            }
        }
    })?;
    loop {
        match rx.recv_timeout(TICK) {
            Ok(sock) => {
                clock.check()?;
                return sock;
            }
            Err(RecvTimeoutError::Timeout) => clock.check()?,
            Err(RecvTimeoutError::Disconnected) => return Err(Error::Bad("the connection's thread failed")),
        }
    }
}

/// The first of the host's addresses that takes a connection; none more
/// is tried once `gone` is set.
fn open(host: &str, port: u16, gone: &AtomicBool) -> Result<TcpStream, Error> {
    let mut last = None;
    for addr in (host, port).to_socket_addrs()? {
        if gone.load(Ordering::SeqCst) {
            return Err(Error::Stopped);
        }
        match TcpStream::connect_timeout(&addr, CONNECT) {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(last.map_or(Error::Bad("the host has no address"), Error::from))
}

/// Writes `parts` whole on a nonblocking socket. A blocking write can
/// outlast its timeout while the peer reads a little at a time.
fn put(conn: &mut Conn<'_>, parts: &[&[u8]], clock: &Clock) -> Result<(), Error> {
    conn.socket().set_nonblocking(true)?;
    put_parts(conn, parts, clock, |conn| matches!(conn, Conn::Tls(s) if s.conn.wants_write()))?;
    conn.socket().set_nonblocking(false).map_err(Error::from)
}

fn put_parts<W: Write>(conn: &mut W, parts: &[&[u8]], clock: &Clock, pending_tls: impl Fn(&W) -> bool) -> Result<(), Error> {
    // Bound the work between stop checks to the TLS stream's 64 KiB buffer.
    const WRITE_MAX: usize = 64 << 10;
    let mut moved = Instant::now();
    let wait = |e: io::Error, moved: Instant| {
        clock.check()?;
        match e.kind() {
            io::ErrorKind::WouldBlock if moved.elapsed() < CONNECT => {
                std::thread::sleep(TICK / 10);
                Ok(())
            }
            io::ErrorKind::Interrupted => Ok(()),
            _ => Err(Error::Io(e)),
        }
    };
    for mut buf in parts.iter().copied() {
        while !buf.is_empty() {
            clock.check()?;
            let pending_before = pending_tls(conn);
            match conn.write(&buf[..buf.len().min(WRITE_MAX)]) {
                // A partial TLS record write can leave the plaintext buffer full.
                Ok(0) if pending_tls(conn) => wait(io::ErrorKind::WouldBlock.into(), moved)?,
                // The same call can then drain the records without accepting this slice.
                Ok(0) if pending_before => moved = Instant::now(),
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => {
                    buf = &buf[n..];
                    moved = Instant::now();
                }
                Err(e) => wait(e, moved)?,
            }
        }
    }
    loop {
        clock.check()?;
        // Rustls can accept plaintext before the socket takes its records.
        match conn.flush() {
            Ok(()) => return Ok(()),
            Err(e) => wait(e, moved)?,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send<'a>(
    method: &str,
    kind: Option<&str>,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    keep: &[&'static str],
    stop: &'a AtomicBool,
    idle: Duration,
    until: Option<Instant>,
) -> Result<Response<'a>, Error> {
    let (secure, authority, host, port, path) = split(url)?;
    let mut clock = Clock { stop, idle, heard: Instant::now(), until };
    // stopped before it is sent: no connection at all
    clock.check()?;
    let sock = connect(host, port, &clock)?;
    sock.set_nodelay(true)?;
    sock.set_read_timeout(Some(TICK))?;
    sock.set_write_timeout(Some(TICK))?;
    let mut conn = if secure {
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| Error::Bad("not a host name"))?;
        let sock = TlsSocket { socket: sock, stop, until };
        let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(tls()?, name).map_err(io::Error::other)?, sock);
        while tls.conn.is_handshaking() {
            if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
                clock.again(e)?;
            }
        }
        Conn::Tls(Box::new(tls))
    } else {
        Conn::Plain(sock)
    };
    let mut head = Vec::with_capacity(160 + headers.iter().map(|(k, v)| k.len() + v.len() + 4).sum::<usize>());
    write!(head, "{method} {path} HTTP/1.1\r\nHost: {authority}\r\n")?;
    if let Some(kind) = kind {
        write!(head, "Content-Type: {kind}\r\nContent-Length: {}\r\n", body.len())?;
    }
    head.extend_from_slice(b"Connection: close\r\n");
    for (k, v) in headers {
        if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
            return Err(Error::Bad("a header with a line break"));
        }
        for part in [k.as_bytes(), b": ", v.as_bytes(), b"\r\n"] {
            head.extend_from_slice(part);
        }
    }
    head.extend_from_slice(b"\r\n");
    clock.check()?;
    put(&mut conn, &[&head, body], &clock)?;
    clock.heard = Instant::now();
    let mut res = Response { status: 0, headers: Vec::new(), r: BufReader::with_capacity(16 << 10, conn), framing: Framing::Close, clock, size: Vec::new() };
    head.clear();
    res.raw_line(&mut head, LINE_MAX, HEAD_TOO_LONG)?;
    let mut remaining = LINE_MAX - head.len();
    let status = std::str::from_utf8(&head).ok().and_then(|l| l.split_ascii_whitespace().nth(1)).and_then(|s| s.parse().ok());
    res.status = status.ok_or(Error::Bad("an answer with no status"))?;
    loop {
        head.clear();
        res.raw_line(&mut head, remaining, HEAD_TOO_LONG)?;
        remaining -= head.len();
        let line = head.trim_ascii();
        if line.is_empty() {
            break;
        }
        let Some(colon) = line.iter().position(|b| *b == b':') else { continue };
        let (name, value) = (&line[..colon], line[colon + 1..].trim_ascii());
        if name.eq_ignore_ascii_case(b"transfer-encoding") && value.eq_ignore_ascii_case(b"chunked") {
            res.framing = Framing::Chunked(Some(0));
        } else if name.eq_ignore_ascii_case(b"content-length") && !matches!(res.framing, Framing::Chunked(_)) {
            let n = std::str::from_utf8(value).ok().and_then(|v| v.parse().ok());
            res.framing = Framing::Length(n.ok_or(Error::Bad("a content-length not a number"))?);
        }
        // only the headers asked for, each once: no other is copied
        if let Some(k) = keep.iter().find(|k| name.eq_ignore_ascii_case(k.as_bytes()))
            && !res.headers.iter().any(|(n, _)| n == k)
            && let Ok(value) = std::str::from_utf8(value)
        {
            res.headers.push((k, value.to_owned()));
        }
    }
    Ok(res)
}

impl Response<'_> {
    /// Header `name`'s value, `name` as `post` was asked to keep it; the
    /// first if it came more than once.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    /// Bytes buffered, read in if none are; 0 at the connection's end.
    /// Stopped, it reads no more, though bytes keep coming.
    fn fill(&mut self) -> Result<usize, Error> {
        self.clock.check()?;
        loop {
            match self.r.fill_buf() {
                Ok(b) => {
                    if !b.is_empty() {
                        self.clock.heard = Instant::now();
                    }
                    return Ok(b.len());
                }
                Err(e) => self.clock.again(e)?,
            }
        }
    }

    /// A line of the connection as it comes, its `\n` kept, onto `out`.
    fn raw_line(&mut self, out: &mut Vec<u8>, limit: usize, too_long: &'static str) -> Result<(), Error> {
        loop {
            if out.len() >= limit {
                return Err(Error::Bad(too_long));
            }
            if self.fill()? == 0 {
                return Err(Error::Bad("the answer ended within a line"));
            }
            let buf = self.r.buffer();
            let (n, done) = buf.iter().position(|b| *b == b'\n').map_or((buf.len(), false), |i| (i + 1, true));
            if n > limit - out.len() {
                return Err(Error::Bad(too_long));
            }
            out.extend_from_slice(&buf[..n]);
            self.r.consume(n);
            if done {
                return Ok(());
            }
        }
    }

    /// The body's next line, its `\n` kept, onto `out`; false at its end.
    /// A last line with no `\n` is a line.
    pub fn line(&mut self, out: &mut Vec<u8>) -> Result<bool, Error> {
        let start = out.len();
        let more = self.upto(out, LINE_MAX + 1)?;
        if out.len() - start > LINE_MAX {
            return Err(Error::Bad("a line of the answer is too long"));
        }
        Ok(more)
    }

    /// The body's next line onto `out`, or its first `cap` bytes; false at
    /// the body's end. Stopped, it reads no more.
    fn upto(&mut self, out: &mut Vec<u8>, cap: usize) -> Result<bool, Error> {
        self.clock.check()?;
        let start = out.len();
        loop {
            let left = match self.framing {
                Framing::Length(0) | Framing::Chunked(None) => return Ok(out.len() > start),
                Framing::Length(n) => n,
                Framing::Chunked(Some(0)) => {
                    // the chunk's size, past the line end of the one before;
                    // the buffer kept, so a chunk costs no allocation
                    let mut size = std::mem::take(&mut self.size);
                    size.clear();
                    let read = loop {
                        if let Err(e) = self.raw_line(&mut size, LINE_MAX, "a line of the answer is too long") {
                            break Err(e);
                        }
                        if !size.trim_ascii().is_empty() {
                            break Ok(());
                        }
                        size.clear();
                    };
                    let hex = size.trim_ascii().split(|b| *b == b';').next().unwrap_or_default();
                    let n = std::str::from_utf8(hex).ok().and_then(|h| u64::from_str_radix(h, 16).ok());
                    self.size = size;
                    read?;
                    let n = n.ok_or(Error::Bad("a chunk size not a number"))?;
                    self.framing = Framing::Chunked((n > 0).then_some(n));
                    continue;
                }
                Framing::Chunked(Some(n)) => n,
                Framing::Close => u64::MAX,
            };
            if self.fill()? == 0 {
                return match self.framing {
                    Framing::Close => Ok(out.len() > start),
                    _ => Err(Error::Bad("the answer ended before its body did")),
                };
            }
            let buf = self.r.buffer();
            let room = (cap - (out.len() - start)).min(usize::try_from(left).unwrap_or(usize::MAX));
            let buf = &buf[..buf.len().min(room)];
            let (n, done) = buf.iter().position(|b| *b == b'\n').map_or((buf.len(), false), |i| (i + 1, true));
            out.extend_from_slice(&buf[..n]);
            self.r.consume(n);
            match &mut self.framing {
                Framing::Length(l) | Framing::Chunked(Some(l)) => *l -= n as u64,
                _ => {}
            }
            if done || out.len() - start >= cap {
                return Ok(true);
            }
        }
    }

    /// The body as text, its first `max` bytes at most: an error's.
    pub fn text(&mut self, max: usize) -> Result<String, Error> {
        let mut out = Vec::new();
        while out.len() < max {
            let room = max - out.len();
            if !self.upto(&mut out, room)? {
                break;
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_splits_as_the_start_check_and_the_connection_read_it() {
        let ok = |url| split(url).unwrap();
        assert_eq!(ok("http://[::1]/v1"), (false, "[::1]", "::1", 80, "/v1"));
        assert_eq!(ok("http://[::1]:9/v1"), (false, "[::1]:9", "::1", 9, "/v1"));
        assert_eq!(ok("https://h.example"), (true, "h.example", "h.example", 443, "/"));
        assert_eq!(ok("http://127.0.0.1:9/v1/responses"), (false, "127.0.0.1:9", "127.0.0.1", 9, "/v1/responses"));
        // the host's address as the connection asks for it
        let (_, _, host, port, _) = ok("http://[::1]:9/v1");
        assert!((host, port).to_socket_addrs().unwrap().all(|a| a.ip().is_loopback() && a.port() == 9));
        for bad in [
            "http://[::1]:x/v1",
            "http://h:99999/",
            "http://h:/",
            "http://[::1/v1",
            "http://[::1]x/",
            "http://[::1]x]/",
            "http://[::1]]/",
            "http://h/v1 x",
            "http://h/v1\r\nX: y",
            "http://h/v1\t",
            "http://h/\u{85}",
            "http:///v1",
            "http://u@h/",
            "ftp://h/",
        ] {
            assert!(matches!(split(bad), Err(Error::Bad(_))), "{bad}");
        }
    }

    /// The time a POST to `url` of `body` takes to end when /stop comes
    /// at `after`, and whether it ended as stopped.
    fn stopped_after(url: &str, body: &[u8], after: Duration) -> (Duration, bool) {
        let stop = AtomicBool::new(after.is_zero());
        let started = Instant::now();
        let set = OnceLock::new();
        std::thread::scope(|s| {
            if !after.is_zero() {
                s.spawn(|| {
                    std::thread::sleep(after);
                    set.set(Instant::now()).unwrap();
                    stop.store(true, Ordering::Relaxed);
                });
            }
            let stopped = matches!(post(url, &[], body, &[], &stop, Duration::from_secs(60)), Err(Error::Stopped));
            (set.get().unwrap_or(&started).elapsed(), stopped)
        })
    }

    /// /stop before the request makes no connection; one while the body
    /// waits on a host that reads none, or on one that reads a little at
    /// a time, ends it within a few `TICK`s.
    #[test]
    fn a_stop_ends_a_write_that_waits_or_moves_slowly() {
        use std::net::TcpListener;
        let after = Duration::from_millis(300);
        let body = vec![b'a'; 64 << 20];
        // reads none: the body fills both sides' buffers, then waits
        let deaf = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", deaf.local_addr().unwrap());
        let (none, stopped) = stopped_after(&url, b"{}", Duration::ZERO);
        assert!(stopped && none < TICK, "stopped before: {none:?}");
        let (waits, stopped) = stopped_after(&url, &body, after);
        assert!(stopped, "the write that waits");
        // reads 16 KB each 5 ms: each write moves a little
        let slow = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", slow.local_addr().unwrap());
        std::thread::spawn(move || {
            let Ok((mut s, _)) = slow.accept() else { return };
            let mut buf = [0; 16 << 10];
            while s.read(&mut buf).is_ok_and(|n| n > 0) {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let (moves, stopped) = stopped_after(&url, &body, after);
        assert!(stopped, "the write that moves slowly");
        eprintln!("back after /stop: write that waits {waits:?}, that moves slowly {moves:?}");
        assert!(waits < 3 * TICK && moves < 3 * TICK, "waits {waits:?}, moves {moves:?}");
    }

    fn loopback_tls() -> (Arc<rustls::ClientConfig>, Arc<rustls::ServerConfig>) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
        // A self-signed localhost certificate and its test-only key.
        let pem = include_bytes!("../../tests/fixtures/loopback-test-tls.pem");
        let cert = CertificateDer::from_pem_slice(pem).unwrap();
        let key = PrivateKeyDer::from_pem_slice(pem).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let client = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        let server = rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert], key).unwrap();
        (Arc::new(client), Arc::new(server))
    }

    fn memory_tls() -> (rustls::ClientConnection, rustls::ServerConnection) {
        let (client, server) = loopback_tls();
        let mut client = rustls::ClientConnection::new(client, "localhost".try_into().unwrap()).unwrap();
        let mut server = rustls::ServerConnection::new(server).unwrap();
        for _ in 0..8 {
            let mut records = Vec::new();
            client.write_tls(&mut records).unwrap();
            server.read_tls(&mut records.as_slice()).unwrap();
            server.process_new_packets().unwrap();
            records.clear();
            server.write_tls(&mut records).unwrap();
            client.read_tls(&mut records.as_slice()).unwrap();
            client.process_new_packets().unwrap();
            if !client.is_handshaking() && !server.is_handshaking() {
                return (client, server);
            }
        }
        panic!("in-memory handshake did not finish");
    }

    #[test]
    fn tls_put_continues_when_a_partial_record_leaves_the_send_buffer_full() {
        struct Burst {
            writes: usize,
            block_until: usize,
            wire: Vec<u8>,
        }
        impl Read for Burst {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
        impl Write for Burst {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                let bytes = match self.writes {
                    1 => &bytes[..1],
                    n if n <= self.block_until => return Err(io::ErrorKind::WouldBlock.into()),
                    _ => bytes,
                };
                self.wire.write(bytes)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let stop = AtomicBool::new(false);
        let clock = Clock { stop: &stop, idle: CONNECT, heard: Instant::now(), until: None };
        let body: Vec<_> = (0..1000).map(|i| (i % 251) as u8).collect();
        let prefix = [b'H'; 32];
        // Allow rustls's post-write attempt to drain the record, then test it blocked too.
        for block_until in [2, 3] {
            let (mut client, mut server) = memory_tls();
            client.set_buffer_limit(Some(prefix.len()));
            client.writer().write_all(&prefix).unwrap();
            let mut stream = rustls::StreamOwned::new(client, Burst { writes: 0, block_until, wire: Vec::new() });
            put_parts(&mut stream, &[&body[..83], &body[83..]], &clock, |s| s.conn.wants_write())
                .unwrap_or_else(|err| panic!("blocked through write {block_until}: {err:?}"));
            assert!(!stream.conn.wants_write());
            let mut wire = stream.sock.wire.as_slice();
            let mut received = Vec::new();
            while !wire.is_empty() {
                assert_ne!(server.read_tls(&mut wire).unwrap(), 0);
                let count = server.process_new_packets().unwrap().plaintext_bytes_to_read();
                let at = received.len();
                received.resize(at + count, 0);
                server.reader().read_exact(&mut received[at..]).unwrap();
            }
            assert_eq!(received, [prefix.as_slice(), &body].concat());
        }
    }

    #[test]
    fn zero_write_without_pending_tls_remains_an_error() {
        let stop = AtomicBool::new(false);
        let clock = Clock { stop: &stop, idle: CONNECT, heard: Instant::now(), until: None };
        let mut conn = io::Cursor::new(&mut [][..]);
        assert!(matches!(put_parts(&mut conn, &[b"body"], &clock, |_| false), Err(Error::Io(e)) if e.kind() == io::ErrorKind::WriteZero));
    }

    #[test]
    fn a_tls_write_without_socket_progress_checks_stop_and_both_deadlines() {
        struct Blocked<'a>(Option<&'a AtomicBool>);
        impl Read for Blocked<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
        impl Write for Blocked<'_> {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                if let Some(stop) = self.0 {
                    stop.store(true, Ordering::Relaxed);
                }
                Err(io::ErrorKind::WouldBlock.into())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for mode in ["stop", "late", "connect"] {
            let stop = AtomicBool::new(false);
            let (mut client, _) = memory_tls();
            client.writer().write_all(b"pending").unwrap();
            let mut stream = rustls::StreamOwned::new(client, Blocked((mode == "stop").then_some(&stop)));
            let at = Instant::now();
            let until = (mode == "late").then(|| at + TICK);
            let clock = Clock { stop: &stop, idle: CONNECT, heard: at, until };
            let result = put_parts(&mut stream, &[b"body"], &clock, |s| s.conn.wants_write());
            assert!(stream.conn.wants_write());
            match mode {
                "stop" => assert!(matches!(result, Err(Error::Stopped)) && at.elapsed() < 3 * TICK, "{result:?}"),
                "late" => assert!(matches!(result, Err(Error::Late)), "{result:?}"),
                _ => {
                    assert!(matches!(result, Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock));
                    assert!(at.elapsed() >= CONNECT);
                }
            }
        }
    }

    #[test]
    fn a_large_tls_body_arrives_whole_at_a_slow_reader() {
        let (client, server) = loopback_tls();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let sock = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        for s in [&sock, &peer] {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let stop = AtomicBool::new(false);
        let sock = TlsSocket { socket: sock, stop: &stop, until: None };
        let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(client, "localhost".try_into().unwrap()).unwrap(), sock);
        let mut peer = rustls::StreamOwned::new(rustls::ServerConnection::new(server).unwrap(), peer);
        let body: Vec<_> = (0..6 << 20).map(|i| (i % 251) as u8).collect();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut received = [0; 16 << 10];
                for expected in body.chunks(received.len()) {
                    std::thread::sleep(Duration::from_millis(1));
                    let received = &mut received[..expected.len()];
                    peer.read_exact(received).unwrap();
                    assert!(received == expected, "the TLS body changed");
                }
                peer.write_all(b"K").unwrap();
                peer.flush().unwrap();
            });
            while tls.conn.is_handshaking() {
                tls.conn.complete_io(&mut tls.sock).unwrap();
            }
            let clock = Clock { stop: &stop, idle: Duration::from_secs(5), heard: Instant::now(), until: None };
            let mut conn = Conn::Tls(Box::new(tls));
            put(&mut conn, &[&body], &clock).unwrap();
            assert!(matches!(&conn, Conn::Tls(tls) if !tls.conn.wants_write()));
            let mut ack = [0];
            conn.read_exact(&mut ack).unwrap();
            assert_eq!(&ack, b"K");
        });
    }

    #[test]
    fn tls_handshake_checks_stop_and_deadline_between_socket_reads() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/v1", listener.local_addr().unwrap());
        assert!(matches!(post(&url, &[], b"{}", &[], &AtomicBool::new(true), Duration::from_secs(5)), Err(Error::Stopped)));
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock));
        listener.set_nonblocking(false).unwrap();
        for deadline in [false, true] {
            let stop = AtomicBool::new(false);
            let until = deadline.then(|| Instant::now() + 3 * TICK);
            std::thread::scope(|s| {
                s.spawn(|| {
                    let (mut peer, _) = listener.accept().unwrap();
                    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    assert_ne!(peer.read(&mut [0; 4096]).unwrap(), 0);
                    // A partial handshake record, arriving without a pause as long as TICK.
                    peer.write_all(&[22, 3, 3, 4, 0]).unwrap();
                    for i in 0..80 {
                        if i == 3 && !deadline {
                            stop.store(true, Ordering::Relaxed);
                        }
                        if peer.write_all(&[0]).is_err() {
                            break;
                        }
                        std::thread::sleep(TICK / 10);
                    }
                });
                let error = send("POST", None, &url, &[], b"", &[], &stop, Duration::from_secs(5), until).err().unwrap();
                assert!(if deadline { matches!(error, Error::Late) } else { matches!(error, Error::Stopped) }, "{error:?}");
            });
        }
    }

    #[test]
    fn tls_application_record_checks_stop_deadline_and_idle() {
        let (client, server) = loopback_tls();
        for mode in ["stop", "late", "idle"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let sock = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (peer, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(TICK)).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let stop = AtomicBool::new(false);
            let (ready, start) = mpsc::channel();
            std::thread::scope(|s| {
                let (stop, server) = (&stop, server.clone());
                s.spawn(move || {
                    let mut peer = rustls::StreamOwned::new(rustls::ServerConnection::new(server).unwrap(), peer);
                    peer.read_exact(&mut [0; 1]).unwrap();
                    start.recv_timeout(Duration::from_secs(2)).unwrap();
                    // Raw fragment of an application data record after a valid handshake.
                    peer.sock.write_all(&[23, 3, 3, 4, 0]).unwrap();
                    if mode == "idle" {
                        // Leave the record incomplete while the client waits.
                        let _ = peer.sock.read(&mut [0; 1]);
                        return;
                    }
                    for i in 0..80 {
                        if i == 3 && mode == "stop" {
                            stop.store(true, Ordering::Relaxed);
                        }
                        if peer.sock.write_all(&[0]).is_err() {
                            break;
                        }
                        std::thread::sleep(TICK / 10);
                    }
                });
                let sock = TlsSocket { socket: sock, stop, until: None };
                let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(client.clone(), "localhost".try_into().unwrap()).unwrap(), sock);
                while tls.conn.is_handshaking() {
                    tls.conn.complete_io(&mut tls.sock).unwrap();
                }
                tls.write_all(b"G").unwrap();
                tls.flush().unwrap();
                let until = (mode == "late").then(|| Instant::now() + 3 * TICK);
                tls.sock.until = until;
                let idle = if mode == "idle" { 2 * TICK } else { Duration::from_secs(5) };
                let clock = Clock { stop, idle, heard: Instant::now(), until };
                let mut res = Response {
                    status: 200,
                    headers: Vec::new(),
                    r: BufReader::new(Conn::Tls(Box::new(tls))),
                    framing: Framing::Close,
                    clock,
                    size: Vec::new(),
                };
                ready.send(()).unwrap();
                let error = res.line(&mut Vec::new()).unwrap_err();
                assert!(matches!((mode, &error), ("stop", Error::Stopped) | ("late", Error::Late) | ("idle", Error::Idle)), "{mode}: {error:?}");
            });
        }
    }

    /// Stop while two workers wait. Neither caller waits for the worker,
    /// and another caller can stop while it waits for a free place.
    #[test]
    fn a_stop_ends_a_connect_and_stopped_ones_stay_few() {
        static LIVE: Connections = Connections::new(2);
        let running = || LIVE.state.lock().unwrap().running.len();
        let stop = Arc::new(AtomicBool::new(false));
        let clock = Clock { stop: &stop, idle: Duration::from_secs(60), heard: Instant::now(), until: None };
        let mut held = Vec::new();
        for n in 1..=2 {
            stop.store(false, Ordering::Relaxed);
            let (release, blocked) = mpsc::channel::<()>();
            let stop_worker = stop.clone();
            let started = Instant::now();
            let got = connect_on("", 0, &clock, &LIVE, ConnectOwner::App, move |_, _, _| {
                stop_worker.store(true, Ordering::Relaxed);
                let _ = blocked.recv_timeout(Duration::from_secs(5));
                Err(Error::Stopped)
            });
            assert!(matches!(got, Err(Error::Stopped)), "{got:?}");
            assert!(started.elapsed() < 3 * TICK);
            assert_eq!(running(), n);
            held.push(release);
        }
        stop.store(false, Ordering::Relaxed);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(TICK);
                stop.store(true, Ordering::Relaxed);
            });
            let started = Instant::now();
            let got = connect_on("", 0, &clock, &LIVE, ConnectOwner::App, |_, _, _| panic!("no slot is free"));
            assert!(matches!(got, Err(Error::Stopped)), "{got:?}");
            assert!(started.elapsed() < 3 * TICK);
        });
        assert_eq!(running(), 2);
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(1);
        while running() != 0 {
            assert!(Instant::now() < deadline, "the workers did not return their slots");
            std::thread::sleep(TICK / 10);
        }
    }

    #[test]
    fn a_project_with_two_connections_waiting_does_not_hold_up_its_neighbor() {
        static POOL: Connections = Connections::new(CONNECTING_MAX);
        fn clock(stop: &AtomicBool) -> Clock<'_> {
            Clock { stop, idle: Duration::from_secs(5), heard: Instant::now(), until: None }
        }
        let dir = tempfile::tempdir().unwrap();
        let project = |name| crate::platform::log::Target::open(&dir.path().join(name)).unwrap();
        let (a, b) = (project("a"), project("b"));
        let stop = Arc::new(AtomicBool::new(false));
        let (a1, a2, waiting) = {
            let _scope = a.enter();
            let stopping = stop.clone();
            let a1 = POOL.take(connect_owner(), &clock(&stop)).unwrap();
            let worker = crate::platform::log::spawn(std::thread::Builder::new().name("inherited-endpoint".into()), move || {
                POOL.take(connect_owner(), &clock(&stopping))
            })
            .unwrap();
            let a2 = worker.join().unwrap().unwrap();
            let stopping = stop.clone();
            let waiting = crate::platform::log::spawn(std::thread::Builder::new().name("inherited-endpoint".into()), move || {
                POOL.take(connect_owner(), &clock(&stopping))
            })
            .unwrap();
            (a1, a2, waiting)
        };
        let clock = clock(&stop);
        while POOL.state.lock().unwrap().waiting.is_empty() {
            assert!(!waiting.is_finished(), "an inherited worker bypassed its project's limit");
            clock.check().unwrap();
            std::thread::yield_now();
        }
        let _scope = b.enter();
        let b1 = POOL.take(connect_owner(), &clock).unwrap();
        let b2 = POOL.take(connect_owner(), &clock).unwrap();
        assert_eq!(POOL.state.lock().unwrap().running.len(), 4);
        stop.store(true, Ordering::Release);
        assert!(matches!(waiting.join().unwrap(), Err(Error::Stopped)));
        assert!(POOL.state.lock().unwrap().waiting.is_empty());
        drop((a1, a2, b1, b2));
        assert!(POOL.state.lock().unwrap().running.is_empty());
    }

    /// A 3xx is the answer: its `Location` is not followed, nor kept
    /// unless asked for.
    #[test]
    fn a_redirect_is_the_answer_and_not_followed() {
        use std::net::TcpListener;
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        b.set_nonblocking(true).unwrap();
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a", a.local_addr().unwrap());
        let to = format!("http://{}/b?secret=s3", b.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = a.accept().unwrap();
            // Read the whole request, its body `{}` last: a close with
            // unread bytes sends a reset that can beat the answer.
            let mut got = Vec::new();
            let mut buf = [0; 4096];
            while !got.ends_with(b"\r\n\r\n{}") {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "the request ended early");
                got.extend_from_slice(&buf[..n]);
            }
            write!(s, "HTTP/1.1 307 Temporary Redirect\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let stop = AtomicBool::new(false);
        let res = post(&url, &[], b"{}", &["Mcp-Session-Id"], &stop, Duration::from_secs(5)).unwrap();
        server.join().unwrap();
        assert_eq!(res.status, 307);
        assert_eq!(res.header("Location"), None);
        assert!(b.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock), "the redirect's target got a connection");
    }

    #[test]
    fn the_whole_response_head_has_a_byte_limit() {
        use std::net::TcpListener;
        for extra in [0, 1] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    assert!(reader.read_until(b'\n', &mut line).unwrap() > 0);
                    if line == b"\r\n" {
                        break;
                    }
                }
                let mut head = b"HTTP/1.1 200 OK\r\n".to_vec();
                for _ in 0..3 {
                    head.extend_from_slice(b"X-Pad: ");
                    head.resize(head.len() + LINE_MAX / 4, b'a');
                    head.extend_from_slice(b"\r\n");
                }
                head.extend_from_slice(b"X-Pad: ");
                head.resize(LINE_MAX + extra - 4, b'a');
                head.extend_from_slice(b"\r\n\r\n");
                let _ = conn.write_all(&head);
            });
            let stop = AtomicBool::new(false);
            let reply = get(&url, &[], &stop, Duration::from_secs(5));
            server.join().unwrap();
            if extra == 0 {
                assert_eq!(reply.unwrap().status, 200);
            } else {
                assert!(matches!(reply, Err(Error::Bad("the answer's head is too long"))));
            }
        }
    }

    /// A connect its wait left tries no further address.
    #[test]
    fn a_connect_left_by_its_wait_tries_no_further_address() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(matches!(open("127.0.0.1", port, &AtomicBool::new(true)), Err(Error::Stopped)));
        assert!(l.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock), "no connection");
        assert!(open("127.0.0.1", port, &AtomicBool::new(false)).is_ok());
    }
}
