//! One-use permission for Tern's My messages helper. The file holds the
//! socket and token. Only its path goes on the command line. After the
//! versioned handshake, the stream carries Tern SDK bytes.

use std::collections::HashMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::ipc::{self, Stream};
#[cfg(windows)]
use interprocess::local_socket::prelude::*;

pub(crate) const INBOX: &[u8] = b"collab-inbox ";
const VERSION: u32 = 3;
pub(crate) const TTL: Duration = Duration::from_secs(30);
const ANSWER_WAIT: Duration = Duration::from_secs(5);
const STOP_POLL: Duration = Duration::from_millis(10);
const ACCEPTED: &str = "ok";
const REFUSED: &str = "refused ";
const FILE_PREFIX: &str = "inbox-";
const FILE_SUFFIX: &str = ".invite";
const NAME_BYTES: usize = 16;

type Token = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Expired,
    Version,
    Unknown,
    Closed,
}

impl Refused {
    const ALL: [Self; 4] = [Self::Expired, Self::Version, Self::Unknown, Self::Closed];

    fn text(self) -> &'static str {
        match self {
            Self::Expired => "the invitation expired",
            Self::Version => "the helper speaks another version",
            Self::Unknown => "the invitation is unknown or used",
            Self::Closed => "collab stopped",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl std::error::Error for Refused {}

struct Slot {
    path: PathBuf,
    deadline: Instant,
    tx: SyncSender<Result<Stream, Refused>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Default)]
struct Slots {
    closed: bool,
    open: HashMap<Token, Slot>,
}

#[derive(Default)]
pub(crate) struct Pending {
    slots: Mutex<Slots>,
}

impl Pending {
    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn invite(self: &Arc<Self>, data: &Path, sock: &Path, ttl: Duration) -> io::Result<Invitation> {
        let sock = sock.to_str().filter(|s| !s.contains('\n')).ok_or_else(|| io::Error::other("The socket path is not valid UTF-8 on one line."))?;
        let token: Token = random()?;
        let path = data.join(format!("{FILE_PREFIX}{}{FILE_SUFFIX}", hex(&random::<NAME_BYTES>()?)));
        write_new(&path, format!("{sock}\n{}\n", hex(&token)).as_bytes())?;
        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + ttl;
        let slot = Slot { path: path.clone(), deadline, tx };
        let mut slots = self.lock();
        if slots.closed {
            return Err(io::Error::other(Refused::Closed));
        }
        slots.open.insert(token, slot);
        Ok(Invitation { path, token, rx, pending: self.clone(), deadline })
    }

    pub(crate) fn close(&self) {
        let open = {
            let mut slots = self.lock();
            slots.closed = true;
            std::mem::take(&mut slots.open)
        };
        drop(open);
    }

    pub(crate) fn serve(&self, rest: &[u8], mut stream: Stream) -> io::Result<()> {
        let line = std::str::from_utf8(rest).unwrap_or_default().trim_end();
        let (version, token) = line.split_once(' ').unwrap_or_default();
        let slot = unhex(token).and_then(|t| self.lock().open.remove(&t));
        let Some(slot) = slot else {
            return writeln!(stream, "{REFUSED}{}", Refused::Unknown);
        };
        let refused = if Instant::now() >= slot.deadline {
            Some(Refused::Expired)
        } else if version.parse() != Ok(VERSION) {
            Some(Refused::Version)
        } else {
            None
        };
        // Take the permission and remove its file before sending either answer.
        let tx = slot.tx.clone();
        drop(slot);
        if let Some(r) = refused {
            let _ = tx.try_send(Err(r));
            return writeln!(stream, "{REFUSED}{r}");
        }
        writeln!(stream, "{ACCEPTED}")?;
        let _ = tx.try_send(Ok(stream));
        Ok(())
    }
}

pub(crate) struct Invitation {
    path: PathBuf,
    token: Token,
    rx: Receiver<Result<Stream, Refused>>,
    pending: Arc<Pending>,
    deadline: Instant,
}

impl Invitation {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn try_accept(&mut self) -> Result<Option<Stream>, Refused> {
        match self.rx.try_recv() {
            Ok(r) => r.map(Some),
            Err(TryRecvError::Empty) if Instant::now() >= self.deadline => {
                self.withdraw();
                self.rx.try_recv().unwrap_or(Err(Refused::Expired)).map(Some)
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Refused::Closed),
        }
    }

    fn withdraw(&self) {
        let slot = self.pending.lock().open.remove(&self.token);
        drop(slot);
    }
}

impl Drop for Invitation {
    fn drop(&mut self) {
        self.withdraw();
    }
}

pub(crate) fn connect(path: &Path, stop: &AtomicBool) -> io::Result<Stream> {
    connect_within(path, stop, ANSWER_WAIT)
}

// The side block does not own a Collab session. It only carries Tern's bytes.
pub(crate) fn relay(mut stream: Stream) -> io::Result<()> {
    use tern_sdk::term::{Terminal, Tty};

    stream.set_nonblocking(true)?;
    let mut tty = Tty::open()?;
    let mut bytes = [0; 8192];
    loop {
        match stream.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(n) => tty.write(&bytes[..n])?,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        match tty.read(&mut bytes, Some(STOP_POLL))? {
            Some(0) => return Ok(()),
            Some(n) => write_until(&mut stream, &bytes[..n], &|| false)?,
            None => {}
        }
    }
}

/// Writes on a nonblocking stream without leaving an unbounded wait for a
/// reader that stopped. An incomplete frame ends the connection.
pub(crate) fn write_until(stream: &mut Stream, mut bytes: &[u8], stop: &dyn Fn() -> bool) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(1);
    while !bytes.is_empty() {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(STOP_POLL),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// SDK terminal on a worker thread, never on the main screen's loop.
pub(crate) struct Terminal {
    stream: Stream,
    stopped: Arc<AtomicBool>,
    input: InputLimit,
}

impl Terminal {
    pub(crate) fn new(stream: Stream, stopped: Arc<AtomicBool>) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self { stream, stopped, input: InputLimit::default() })
    }
}

impl tern_sdk::term::Terminal for Terminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        write_until(&mut self.stream, bytes, &|| self.stopped.load(Ordering::Acquire))
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let until = timeout.map(|t| Instant::now() + t);
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return Ok(Some(0));
            }
            match self.stream.read(buf) {
                Ok(n) => {
                    self.input.check(&buf[..n])?;
                    return Ok(Some(n));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let wait = until.map_or(STOP_POLL, |t| STOP_POLL.min(t.saturating_duration_since(Instant::now())));
                    if wait.is_zero() {
                        return Ok(None);
                    }
                    std::thread::sleep(wait);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

const INPUT_LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct InputLimit {
    held: usize,
    tail: u64,
    state: InputState,
}

#[derive(Default)]
enum InputState {
    #[default]
    Plain,
    Escape,
    String,
    Csi,
    Paste,
}

impl InputLimit {
    fn check(&mut self, bytes: &[u8]) -> io::Result<()> {
        use InputState::*;
        const PASTE_START: u64 = u64::from_be_bytes(*b"\0\0\x1b[200~");
        const PASTE_END: u64 = u64::from_be_bytes(*b"\0\0\x1b[201~");
        for &b in bytes {
            self.tail = self.tail << 8 | u64::from(b);
            self.state = match self.state {
                Plain if b == 0x1b => Escape,
                Escape if matches!(b, b'_' | b']') => String,
                Escape if b == b'[' => Csi,
                Escape if b == 0x1b => Escape,
                String if b == 0x07 || self.tail as u16 == 0x1b5c => Plain,
                String => String,
                Csi if self.tail & 0x0000_ffff_ffff_ffff == PASTE_START => Paste,
                Csi if (0x40..=0x7e).contains(&b) => Plain,
                Csi if b == 0x1b => Escape,
                Csi => Csi,
                Paste if self.tail & 0x0000_ffff_ffff_ffff == PASTE_END => Plain,
                Paste => Paste,
                Plain | Escape => Plain,
            };
            if matches!(self.state, Plain) {
                self.held = 0;
            } else {
                self.held += 1;
                if self.held > INPUT_LIMIT {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Tern input exceeds the frame limit."));
                }
            }
        }
        Ok(())
    }
}

// Named pipes can block without a read timeout. Leave a stuck handshake on
// its own thread; it goes with the helper, not the group.
fn connect_within(path: &Path, stop: &AtomicBool, wait: Duration) -> io::Result<Stream> {
    let stopped = || io::Error::new(io::ErrorKind::Interrupted, "Stopped while waiting for collab.");
    if stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let deadline = Instant::now() + wait;
    let path = path.to_owned();
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("inbox-connect".into()).spawn(move || {
        let _ = tx.send(handshake(&path));
    })?;
    loop {
        match rx.recv_timeout(STOP_POLL.min(deadline.saturating_duration_since(Instant::now()))) {
            Ok(r) => return r,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(io::Error::other("The connection thread ended without an answer.")),
            Err(mpsc::RecvTimeoutError::Timeout) if stop.load(Ordering::Relaxed) => return Err(stopped()),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "collab did not answer in time."));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn handshake(path: &Path) -> io::Result<Stream> {
    let mut text = String::new();
    std::fs::File::open(path)?.take(8192).read_to_string(&mut text)?;
    let mut lines = text.lines();
    let (Some(sock), Some(token), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "The invitation file is malformed."));
    };
    let mut stream = ipc::connect(Path::new(sock))?;
    writeln!(stream, "collab-inbox {VERSION} {token}")?;
    let answer = read_line(&mut stream)?;
    if answer == ACCEPTED {
        return Ok(stream);
    }
    let refused = answer.strip_prefix(REFUSED).and_then(|r| Refused::ALL.into_iter().find(|k| k.text() == r));
    Err(match refused {
        Some(r) => io::Error::new(io::ErrorKind::PermissionDenied, r),
        None => io::Error::new(io::ErrorKind::InvalidData, "collab gave an unknown answer."),
    })
}

// Read just the handshake; leave the first Tern byte on the stream.
fn read_line(stream: &mut Stream) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0; 1];
    while line.len() < 128 {
        match stream.read(&mut byte)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            _ if byte[0] == b'\n' => return Ok(String::from_utf8_lossy(&line).into_owned()),
            _ => line.push(byte[0]),
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "collab's answer is too long."))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut file = open.open(path)?;
    file.write_all(bytes).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

pub(crate) fn sweep(data: &Path) {
    let Ok(entries) = std::fs::read_dir(data) else { return };
    for e in entries.flatten() {
        let is_invite = e
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(FILE_PREFIX))
            .and_then(|n| n.strip_suffix(FILE_SUFFIX))
            .is_some_and(|n| n.len() == 2 * NAME_BYTES && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        if is_invite {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).map_err(|_| io::Error::other("The system gave no randomness."))?;
    Ok(b)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Token> {
    let mut t = [0; 32];
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(ttl: Duration) -> (tempfile::TempDir, ipc::Listener, Invitation, Arc<Pending>) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("inbox.sock");
        let listener = ipc::bind(&sock).unwrap();
        let pending = Arc::new(Pending::default());
        let invite = pending.invite(dir.path(), &sock, ttl).unwrap();
        (dir, listener, invite, pending)
    }

    fn attempt(listener: &ipc::Listener, pending: &Pending, socket: &str, version: u32, token: &str) -> String {
        let mut client = ipc::connect(Path::new(socket)).unwrap();
        let server = listener.accept().unwrap();
        #[cfg(unix)]
        let (server, _) = server;
        pending.serve(format!("{version} {token}\n").as_bytes(), server).unwrap();
        read_line(&mut client).unwrap()
    }

    #[test]
    fn permits_are_private_one_use_and_removed_before_reply() {
        let (_dir, listener, mut invite, pending) = started(TTL);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(invite.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let body = std::fs::read_to_string(invite.path()).unwrap();
        let (socket, token) = body.trim_end().split_once('\n').unwrap();
        assert_eq!(attempt(&listener, &pending, socket, VERSION, token), "ok");
        assert!(!invite.path().exists());
        assert!(invite.try_accept().unwrap().is_some());
        assert_eq!(attempt(&listener, &pending, socket, VERSION, token), "refused the invitation is unknown or used");
    }

    #[test]
    fn expired_and_old_helpers_are_refused_and_consume_the_permit() {
        for (ttl, version, reason) in [(Duration::ZERO, VERSION, Refused::Expired), (TTL, VERSION - 1, Refused::Version)] {
            let (_dir, listener, mut invite, pending) = started(ttl);
            let body = std::fs::read_to_string(invite.path()).unwrap();
            let (socket, token) = body.trim_end().split_once('\n').unwrap();
            assert_eq!(attempt(&listener, &pending, socket, version, token), format!("refused {reason}"));
            assert!(!invite.path().exists());
            assert!(matches!(invite.try_accept(), Err(r) if r == reason));
            assert_eq!(attempt(&listener, &pending, socket, VERSION, token), "refused the invitation is unknown or used");
        }
    }

    #[test]
    fn a_stop_withdraws_the_permit_and_interrupts_connection() {
        let (_dir, _listener, mut invite, pending) = started(TTL);
        let stop = AtomicBool::new(true);
        assert_eq!(connect(invite.path(), &stop).unwrap_err().kind(), io::ErrorKind::Interrupted);
        pending.close();
        assert!(!invite.path().exists());
        assert!(matches!(invite.try_accept(), Err(Refused::Closed)));
    }

    #[test]
    fn existing_files_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.invite");
        write_new(&path, b"old").unwrap();
        assert_eq!(write_new(&path, b"new").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(path).unwrap(), b"old");
    }

    #[test]
    fn an_oversized_event_or_paste_is_rejected_across_reads() {
        let chunk = [b'a'; 4096];
        for prefix in [b"\x1b_tsp;".as_slice(), b"\x1b]877;tsp;".as_slice(), b"\x1b[200~".as_slice()] {
            let mut bound = InputLimit::default();
            for byte in prefix {
                bound.check(&[*byte]).unwrap();
            }
            for _ in 0..(INPUT_LIMIT / chunk.len() - 1) {
                bound.check(&chunk).unwrap();
            }
            assert_eq!(bound.check(&chunk).unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_interrupts_a_write_to_a_helper_that_does_not_read() {
        use tern_sdk::term::Terminal as _;

        let (stream, _helper) = Stream::pair().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let mut terminal = Terminal::new(stream, stopped.clone()).unwrap();
        let bytes = vec![b'a'; 8 << 20];
        let thread = std::thread::spawn(move || terminal.write(&bytes));
        std::thread::sleep(Duration::from_millis(40));
        assert!(!thread.is_finished());
        stopped.store(true, Ordering::Release);
        assert_eq!(thread.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
