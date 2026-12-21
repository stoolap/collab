//! Forward folder opens and Windows notification clicks to the running app.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use collab::platform::ipc::desktop as ipc;

const TIMEOUT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(10);
const MAGIC: [u8; 4] = *b"CLD1";
#[cfg(any(windows, test))]
const NOTICE_MAGIC: [u8; 4] = *b"CLN1";
const LIMIT: usize = 65_536;
const ACCEPT: u8 = 1;
const REJECT: u8 = 0;

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Open(Option<PathBuf>),
    #[cfg(any(windows, test))]
    Activate(NoticeClick),
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeClick {
    pub session: u64,
    pub id: u64,
}

#[cfg(any(windows, test))]
impl NoticeClick {
    pub fn active_id(self, session: Option<u64>) -> Option<u64> {
        (session == Some(self.session)).then_some(self.id)
    }

    /// `Some(None)` means this is a notification launch, but it is not valid.
    /// Even malformed notification launches must not become project paths.
    pub fn argument(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<Option<Self>> {
        let first = args.next()?;
        let text = first.as_encoded_bytes();
        if !text.get(..7)?.eq_ignore_ascii_case(b"collab:") {
            return None;
        }
        if args.next().is_some() {
            return Some(None);
        }
        Some(text.strip_prefix(b"collab:notice:").and_then(|body| {
            let (session, rest) = body.split_at_checked(16)?;
            Some(Self { session: hex(session)?, id: hex(rest.strip_prefix(b":")?)? })
        }))
    }
}

#[cfg(any(windows, test))]
fn hex(text: &[u8]) -> Option<u64> {
    if text.len() != 16 || !text.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(text).ok()?, 16).ok().filter(|id| *id != 0)
}

#[cfg(any(windows, test))]
pub fn activate(endpoint: &Path, click: NoticeClick) -> io::Result<Launch> {
    let stop = AtomicBool::new(false);
    let wait = Wait::new(&stop, TIMEOUT);
    loop {
        wait.check()?;
        match ipc::connect(endpoint) {
            Ok(mut stream) => {
                stream.allow_focus();
                let mut body = [0; 16];
                body[..8].copy_from_slice(&click.session.to_le_bytes());
                body[8..].copy_from_slice(&click.id.to_le_bytes());
                return send_record(&wait, &mut stream, NOTICE_MAGIC, &body);
            }
            Err(error) if pending(&error) || error.kind() == io::ErrorKind::TimedOut => wait.pause()?,
            Err(error) => return Err(error),
        }
    }
}

pub enum Launch {
    Owner(ipc::Owner),
    Forwarded,
    Rejected,
}

pub fn start(endpoint: &Path, project: Option<&Path>) -> io::Result<Launch> {
    let stop = AtomicBool::new(false);
    let wait = Wait::new(&stop, TIMEOUT);
    try_start(&wait, endpoint, project)
}

fn try_start(wait: &Wait<'_>, endpoint: &Path, project: Option<&Path>) -> io::Result<Launch> {
    loop {
        wait.check()?;
        if let Some(owner) = ipc::Owner::acquire(endpoint)? {
            return Ok(Launch::Owner(owner));
        }
        match ipc::connect(endpoint) {
            Ok(mut stream) => {
                stream.allow_focus();
                return send(wait, &mut stream, project);
            }
            Err(error) if pending(&error) || matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut) => {
                wait.pause()?;
            }
            Err(error) => return Err(error),
        }
    }
}

pub struct Server {
    stop: Arc<AtomicBool>,
    wake: ipc::StopListener,
    thread: Option<JoinHandle<()>>,
    _owner: Arc<ipc::Owner>,
}

impl Server {
    pub fn start(owner: ipc::Owner, queue: impl Fn(Request) -> bool + Send + 'static) -> io::Result<Self> {
        Self::start_with(owner, queue, ipc::Listener::accept)
    }

    fn start_with(
        mut owner: ipc::Owner,
        queue: impl Fn(Request) -> bool + Send + 'static,
        accept: impl Fn(&ipc::Listener) -> io::Result<Option<ipc::Stream>> + Send + 'static,
    ) -> io::Result<Self> {
        let (listener, wake) = owner.listen()?;
        let owner = Arc::new(owner);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new().name("collab-launch".into()).spawn({
            let stop = stop.clone();
            // Keep the lock until the listener closes even if waking it fails.
            let owner = owner.clone();
            move || {
                while !stop.load(Ordering::Acquire) {
                    let mut stream = match accept(&listener) {
                        Ok(Some(stream)) if !stop.load(Ordering::Acquire) => stream,
                        Ok(_) => break,
                        Err(error) if pending(&error) => continue,
                        Err(error) => {
                            eprintln!("Could not accept a Collab launch request: {error}");
                            break;
                        }
                    };
                    let wait = Wait::new(&stop, TIMEOUT);
                    let accepted = receive(&wait, &mut stream).is_ok_and(|request| wait.check().is_ok() && queue(request));
                    let reply = if accepted { ACCEPT } else { REJECT };
                    if write(&wait, &mut stream, &[reply]).is_err() {
                        stream.abort();
                    }
                }
                drop(listener);
                drop(owner);
            }
        })?;
        Ok(Self { stop, wake, thread: Some(thread), _owner: owner })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            if let Err(error) = self.wake.wake(|| thread.is_finished()) {
                eprintln!("Could not wake the Collab launch listener: {error}");
                return;
            }
            let _ = thread.join();
        }
    }
}

struct Wait<'a> {
    stop: &'a AtomicBool,
    end: Instant,
}

impl<'a> Wait<'a> {
    fn new(stop: &'a AtomicBool, time: Duration) -> Self {
        Self { stop, end: Instant::now() + time }
    }

    fn check(&self) -> io::Result<()> {
        if self.stop.load(Ordering::Acquire) {
            Err(io::ErrorKind::Interrupted.into())
        } else if Instant::now() >= self.end {
            Err(io::Error::new(io::ErrorKind::TimedOut, "The running Collab app did not respond"))
        } else {
            Ok(())
        }
    }

    fn pause(&self) -> io::Result<()> {
        self.check()?;
        thread::sleep(RETRY.min(self.end.saturating_duration_since(Instant::now())));
        Ok(())
    }
}

fn send(wait: &Wait<'_>, stream: &mut (impl Read + Write), project: Option<&Path>) -> io::Result<Launch> {
    let path = project.map(encode_path).unwrap_or_default();
    if path.len() > LIMIT {
        return Err(invalid("The project path is too long"));
    }
    send_record(wait, stream, MAGIC, &path)
}

fn send_record(wait: &Wait<'_>, stream: &mut (impl Read + Write), magic: [u8; 4], body: &[u8]) -> io::Result<Launch> {
    let mut header = [0; 8];
    header[..4].copy_from_slice(&magic);
    header[4..].copy_from_slice(&(body.len() as u32).to_le_bytes());
    write(wait, stream, &header)?;
    write(wait, stream, body)?;
    let mut reply = [0];
    read(wait, stream, &mut reply)?;
    match reply[0] {
        ACCEPT => Ok(Launch::Forwarded),
        REJECT => Ok(Launch::Rejected),
        _ => Err(invalid("Invalid Collab launch reply")),
    }
}

fn receive(wait: &Wait<'_>, stream: &mut impl Read) -> io::Result<Request> {
    let mut header = [0; 8];
    read(wait, stream, &mut header)?;
    let [a, b, c, d, e, f, g, h] = header;
    let len = u32::from_le_bytes([e, f, g, h]) as usize;
    #[cfg(any(windows, test))]
    if [a, b, c, d] == NOTICE_MAGIC {
        if len != 16 {
            return Err(invalid("Invalid Collab notification request"));
        }
        let mut body = [0; 16];
        read(wait, stream, &mut body)?;
        let token = u128::from_le_bytes(body);
        let (session, id) = (token as u64, (token >> 64) as u64);
        if session == 0 || id == 0 || matches!(stream.read(&mut [0]), Ok(1)) {
            return Err(invalid("Invalid Collab notification request"));
        }
        return Ok(Request::Activate(NoticeClick { session, id }));
    }
    if [a, b, c, d] != MAGIC || len > LIMIT {
        return Err(invalid("Invalid Collab launch request"));
    }
    if len == 0 {
        return Ok(Request::Open(None));
    }
    let mut path = vec![0; len];
    read(wait, stream, &mut path)?;
    let path = decode_path(path)?;
    if path.is_absolute() { Ok(Request::Open(Some(path))) } else { Err(invalid("A project path must be absolute")) }
}

fn write(wait: &Wait<'_>, stream: &mut impl Write, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        wait.check()?;
        match stream.write(data) {
            Ok(0) => wait.pause()?,
            Ok(count) => data = &data[count..],
            Err(error) if pending(&error) => wait.pause()?,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read(wait: &Wait<'_>, stream: &mut impl Read, mut buffer: &mut [u8]) -> io::Result<()> {
    while !buffer.is_empty() {
        wait.check()?;
        match stream.read(buffer) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => buffer = &mut buffer[count..],
            Err(error) if pending(&error) => wait.pause()?,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn pending(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}

#[cfg(unix)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn decode_path(path: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    if path.contains(&0) {
        return Err(invalid("A project path cannot contain a NUL byte"));
    }
    Ok(std::ffi::OsString::from_vec(path).into())
}

#[cfg(windows)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect()
}

#[cfg(windows)]
fn decode_path(path: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let (pairs, trailing) = path.as_chunks::<2>();
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    if !trailing.is_empty() || units.contains(&0) {
        return Err(invalid("Invalid UTF-16 project path"));
    }
    Ok(std::ffi::OsString::from_wide(&units).into())
}

#[cfg(test)]
mod tests;
