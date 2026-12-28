//! The browser's return when it runs on another computer than collab.
//! Collab Desktop listens there on the port that the sign-in link names, and
//! passes the return through the group's Web port that SSH already forwards,
//! or that a container publishes.
//!
//! The host's side: the connection of `GET /auth/wait?state=…` is held while
//! Desktop listens, and only a second request on it, `GET /auth/callback?…`,
//! brings the return. When SSH ends, that connection ends too: another program
//! that takes the forwarded port gets nothing. Desktop's side: `DesktopReturn`.
//! Neither writes the state or the code to a log or an error.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{AUTHORIZE, CALLBACK, ISSUER, LISTEN, PORT, TICK, callback_query, dec, first_line, page, state_matches};

/// The question that Desktop asks the host's Web port.
pub(crate) const WAIT: &str = "/auth/wait";
/// The most of a response's head that Desktop reads.
const HEAD_MAX: usize = 8 << 10;
/// The host says at once whether the sign-in waits. The browser opens after it.
const ASK: Duration = Duration::from_secs(2);
const PASS_ON: Duration = Duration::from_secs(5);

/// The sign-ins of this process that wait for a return.
static WAITING: Mutex<Vec<Weak<Waiting>>> = Mutex::new(Vec::new());

/// A sign-in that waits for its return, until this is dropped.
pub(super) struct Waiting {
    pub state: String,
    port: u16,
    desktop: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Waiting {
    pub(super) fn new(state: &str, port: u16) -> Arc<Self> {
        let new = Arc::new(Self { state: state.to_owned(), port, desktop: AtomicBool::new(false) });
        let mut all = lock(&WAITING);
        all.retain(|one| one.strong_count() > 0);
        all.push(Arc::downgrade(&new));
        new
    }

    /// Whether Desktop listens on the browser's computer.
    pub(super) fn desktop_listens(&self) -> bool {
        self.desktop.load(Ordering::Acquire)
    }

    fn of(query: &str) -> Option<Arc<Self>> {
        lock(&WAITING).iter().filter_map(Weak::upgrade).find(|one| state_matches(query, &one.state))
    }
}

/// Desktop listens for one sign-in, until this is dropped.
pub(crate) struct Listening(Weak<Waiting>);

impl Listening {
    /// None when no sign-in waits with this state, or a Desktop already listens for it.
    pub(crate) fn start(query: &str) -> Option<Self> {
        let waiting = Waiting::of(query)?;
        (!waiting.desktop.swap(true, Ordering::AcqRel)).then(|| Self(Arc::downgrade(&waiting)))
    }

    pub(crate) fn ended(&self) -> bool {
        self.0.strong_count() == 0
    }

    /// Give a return to the sign-in's own listener, as a browser on this
    /// computer does. The listener's response, or None when the return is not
    /// this sign-in's or the sign-in has ended.
    pub(crate) fn deliver(&self, query: &str) -> Option<Vec<u8>> {
        let port = self.0.upgrade().filter(|one| state_matches(query, &one.state))?.port;
        let mut to = connect(port)?;
        to.set_read_timeout(Some(PASS_ON)).ok()?;
        request(&mut to, port, CALLBACK, query).ok()?;
        let mut response = Vec::new();
        to.take(64 << 10).read_to_end(&mut response).ok()?;
        (!response.is_empty()).then_some(response)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(waiting) = self.0.upgrade() {
            waiting.desktop.store(false, Ordering::Release);
        }
    }
}

fn connect(port: u16) -> Option<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(), ASK).ok()?;
    stream.set_write_timeout(Some(ASK)).ok()?;
    Some(stream)
}

fn request(to: &mut TcpStream, port: u16, path: &str, query: &str) -> io::Result<()> {
    to.write_all(format!("GET {path}?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
}

/// The ports that Desktop opens besides `PORT`: programs listen at fixed ports below these.
const FREE_PORTS: std::ops::RangeFrom<u16> = 32768..;

/// A listener on a free port, one that Desktop opens too.
pub(super) fn free_listener() -> io::Result<TcpListener> {
    free_from(|port| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let port = listener.local_addr()?.port();
        Ok((listener, port))
    })
}

/// `bind` opens a port, and for 0 the system gives one. Some systems give
/// lower ones than Desktop opens, or only those: then the same number in the
/// upper half is tried. When all tries fail, the last given port will do.
fn free_from<L>(mut bind: impl FnMut(u16) -> io::Result<(L, u16)>) -> io::Result<L> {
    let mut others = Vec::new();
    loop {
        let (given, port) = bind(0)?;
        if FREE_PORTS.contains(&port) {
            return Ok(given);
        }
        if let Ok((upper, _)) = bind(port | FREE_PORTS.start) {
            return Ok(upper);
        }
        if others.len() == 16 {
            return Ok(given);
        }
        // kept, so that the system gives another one
        others.push(given);
    }
}

/// The port and the state of OpenAI's sign-in link, when it is exactly the one
/// that collab makes. The host chose the link, so any other form opens no port.
fn sign_in_link(link: &str) -> Option<(u16, String)> {
    let query = link.strip_prefix(ISSUER)?.strip_prefix(AUTHORIZE)?.strip_prefix('?')?;
    let (mut port, mut state) = (None, None);
    for part in query.split('#').next()?.split('&') {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let slot_is_free = match dec(key).as_deref() {
            Some("redirect_uri") => {
                let redirect = dec(value)?;
                let number = redirect.strip_prefix("http://127.0.0.1:")?.strip_suffix(CALLBACK)?.parse::<u16>().ok()?;
                (redirect == format!("http://127.0.0.1:{number}{CALLBACK}")).then_some(())?;
                port.replace(number).is_none()
            }
            Some("state") => state.replace(dec(value)?).is_none(),
            _ => true,
        };
        slot_is_free.then_some(())?;
    }
    let port = port.filter(|port| *port == PORT || FREE_PORTS.contains(port))?;
    let state = state.filter(|state| (1..=128).contains(&state.len()) && state.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))?;
    Some((port, state))
}

/// Collab Desktop's one listener for a return to a group on another computer.
#[derive(Default)]
pub struct DesktopReturn(Mutex<Option<Running>>);

struct Running {
    state: String,
    web: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl DesktopReturn {
    /// Whether `listen` can do anything for this link.
    pub fn takes(link: &str) -> bool {
        sign_in_link(link).is_some()
    }

    /// Listen for the return of `link` when it is a sign-in link and the group
    /// at the Web port `web` waits for it. The port closes once `open` is false:
    /// a container's group and its port can outlive their tab. Without a
    /// listener the person pastes the address. Call off the UI thread, before
    /// the browser opens: it can wait for the group's answer.
    pub fn listen(&self, link: &str, web: u16, open: impl Fn() -> bool + Send + 'static) -> bool {
        self.listen_at(Ipv4Addr::LOCALHOST, link, web, open)
    }

    /// `at` is another loopback address in a test, whose host is this computer too.
    pub(crate) fn listen_at(&self, at: Ipv4Addr, link: &str, web: u16, open: impl Fn() -> bool + Send + 'static) -> bool {
        let Some((port, state)) = sign_in_link(link) else { return false };
        let mut slot = lock(&self.0);
        if slot.as_ref().is_some_and(|old| old.state == state && old.web == web && old.thread.as_ref().is_some_and(|thread| !thread.is_finished())) {
            return true;
        }
        // An earlier attempt can still hold the port.
        *slot = None;
        let Ok(listener) = TcpListener::bind((at, port)) else { return false };
        if listener.set_nonblocking(true).is_err() {
            return false;
        }
        let Some(wait) = ask(web, &state) else { return false };
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, expected) = (Arc::clone(&stop), state.clone());
        let go_on = move || !stopped.load(Ordering::Acquire) && open();
        let thread = std::thread::Builder::new().name("sign-in return".into()).spawn(move || serve(listener, wait, &expected, web, &go_on));
        *slot = thread.ok().map(|thread| Running { state, web, stop, thread: Some(thread) });
        slot.is_some()
    }
}

/// A connection that the group holds while its sign-in waits.
fn ask(web: u16, state: &str) -> Option<TcpStream> {
    let until = Instant::now() + ASK;
    let mut wait = connect(web)?;
    request(&mut wait, web, WAIT, &format!("state={state}")).ok()?;
    accepted(&mut wait, until, &|| true).then_some(())?;
    wait.set_nonblocking(true).ok()?;
    Some(wait)
}

/// Whether the response is a 200. The rest of it is the host's data and goes nowhere.
fn accepted(from: &mut TcpStream, until: Instant, go_on: &impl Fn() -> bool) -> bool {
    if from.set_read_timeout(Some(TICK)).is_err() {
        return false;
    }
    let (mut head, mut byte) = (Vec::new(), [0]);
    while head.len() < HEAD_MAX && Instant::now() < until && go_on() {
        match from.read(&mut byte) {
            Ok(0) => return false,
            Ok(_) => head.push(byte[0]),
            Err(e) if waits(&e) => continue,
            Err(_) => return false,
        }
        if head.ends_with(b"\r\n\r\n") {
            return head.starts_with(b"HTTP/1.1 200 ");
        }
    }
    false
}

fn waits(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

fn serve(listener: TcpListener, mut wait: TcpStream, state: &str, web: u16, go_on: &impl Fn() -> bool) {
    let until = Instant::now() + LISTEN;
    while Instant::now() < until && go_on() {
        match wait.read(&mut [0; 64]) {
            Ok(0) => return,
            Err(e) if !waits(&e) => return,
            _ => {}
        }
        if let Ok((mut browser, _)) = listener.accept()
            && let Some(line) = first_line(&mut browser, until, go_on)
        {
            if let Some(query) = callback_query(&line).filter(|query| state_matches(query, state)) {
                drop(listener);
                let _ = browser.write_all(pass_on(query, wait, web, go_on).as_bytes());
                return;
            }
            let reply = page("404 Not Found", "This is not the return of the sign-in that Collab waits for.", "Return to collab to start or retry sign-in.");
            let _ = browser.write_all(reply.as_bytes());
        }
        std::thread::sleep(TICK);
    }
}

/// Only the return's query goes to the host: the browser's headers can hold
/// cookies of other programs on this computer. The page is Desktop's own, as
/// the host must not write to an address of this computer. The tab can close
/// while the browser sends its line, so `go_on` is asked again before the query goes.
fn pass_on(query: &str, mut wait: TcpStream, web: u16, go_on: &impl Fn() -> bool) -> String {
    let until = Instant::now() + PASS_ON;
    if wait.set_nonblocking(false).is_ok() && go_on() && request(&mut wait, web, CALLBACK, query).is_ok() && accepted(&mut wait, until, go_on) {
        page("200 OK", "Sign-in response received.", "Return to collab to see the result.")
    } else {
        page("502 Bad Gateway", "Sign-in response not delivered.", "Copy this page’s address from the address bar and paste it into Collab.")
    }
}

#[cfg(test)]
mod tests;
