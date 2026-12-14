//! My messages beside collab: tern's right pane runs a helper that
//! reaches collab's socket with a one-time invitation. The main process
//! writes the invitation to a 0600 file in the data directory and gives
//! the pane only the file's path. The first valid connection uses the
//! invitation, and the file goes.
//!
//! The helper's first line is "collab-inbox VERSION TOKEN". collab
//! answers "ok" and gives the stream to the main process, or answers
//! "refused REASON". The check reads no database and takes no lock.

use std::collections::HashMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::ipc::{self, Stream};

/// The first line the helper sends: "collab-inbox VERSION TOKEN".
pub const INBOX: &[u8] = b"collab-inbox ";
/// The version of the inbox connection this collab speaks.
pub const VERSION: u32 = 1;
/// How long an invitation waits for its helper.
pub(crate) const TTL: Duration = Duration::from_secs(30);
/// How long the helper waits for collab's answer.
const ANSWER_WAIT: Duration = Duration::from_secs(5);
const ACCEPTED: &str = "ok";
const REFUSED: &str = "refused ";
const FILE_PREFIX: &str = "inbox-";
const FILE_SUFFIX: &str = ".invite";

type Token = [u8; 32];

/// Why a connection was refused. Its text names no path and no token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Expired,
    Version,
    Unknown,
    Closed,
}

impl Refused {
    const ALL: [Refused; 4] = [Refused::Expired, Refused::Version, Refused::Unknown, Refused::Closed];

    fn text(self) -> &'static str {
        match self {
            Refused::Expired => "the invitation expired",
            Refused::Version => "the helper speaks another version",
            Refused::Unknown => "the invitation is unknown or used",
            Refused::Closed => "collab stopped",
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
    deadline: Instant,
    tx: SyncSender<Result<Stream, Refused>>,
}

#[derive(Default)]
struct Slots {
    closed: bool,
    open: HashMap<Token, Slot>,
}

/// The invitations that wait for their helper. The server checks a
/// helper's line against them.
#[derive(Default)]
pub(crate) struct Pending {
    slots: Mutex<Slots>,
}

impl Pending {
    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes an invitation that waits `ttl` for its helper at `sock`. Its
    /// file is in `data`, made new with mode 0600.
    pub(crate) fn invite(self: &Arc<Self>, data: &Path, sock: &Path, ttl: Duration) -> io::Result<Invitation> {
        let sock = sock.to_str().filter(|s| !s.contains('\n')).ok_or_else(|| io::Error::other("The socket path is not valid UTF-8 on one line."))?;
        let token: Token = random()?;
        let path = data.join(format!("{FILE_PREFIX}{}{FILE_SUFFIX}", hex(&random::<16>()?)));
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let written = open.open(&path).and_then(|mut f| f.write_all(format!("{sock}\n{}\n", hex(&token)).as_bytes()));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + ttl;
        let mut slots = self.lock();
        if slots.closed {
            drop(slots);
            let _ = std::fs::remove_file(&path);
            return Err(io::Error::other(Refused::Closed));
        }
        slots.open.insert(token, Slot { deadline, tx });
        drop(slots);
        Ok(Invitation { path, token, rx, pending: self.clone(), deadline })
    }

    /// collab stops: every invitation is refused as Closed.
    pub(crate) fn close(&self) {
        let mut slots = self.lock();
        slots.closed = true;
        slots.open.clear();
    }

    /// Checks a helper's line after INBOX, and answers it on `stream`. A
    /// valid one gives the stream to its invitation.
    pub(crate) fn serve(&self, rest: &[u8], mut stream: Stream) -> io::Result<()> {
        let line = std::str::from_utf8(rest).unwrap_or_default().trim_end();
        let (version, token) = line.split_once(' ').unwrap_or_default();
        let slot = unhex(token).and_then(|t| self.lock().open.remove(&t));
        let Some(slot) = slot else {
            return writeln!(stream, "{REFUSED}{}", Refused::Unknown);
        };
        // the invitation is used either way; its main process learns why
        let refused = if Instant::now() >= slot.deadline {
            Some(Refused::Expired)
        } else if version.parse() != Ok(VERSION) {
            Some(Refused::Version)
        } else {
            None
        };
        if let Some(r) = refused {
            let _ = slot.tx.try_send(Err(r));
            return writeln!(stream, "{REFUSED}{r}");
        }
        writeln!(stream, "{ACCEPTED}")?;
        // the main process gone meanwhile: the stream closes
        let _ = slot.tx.try_send(Ok(stream));
        Ok(())
    }
}

/// The one-time permission the main process gives tern's pane: the path of
/// its file. Dropped, it is withdrawn and its file goes.
pub struct Invitation {
    path: PathBuf,
    token: Token,
    rx: Receiver<Result<Stream, Refused>>,
    pending: Arc<Pending>,
    deadline: Instant,
}

impl Invitation {
    /// The file the helper is started with.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The helper's stream once it connected; None while it has not yet.
    /// It never waits.
    pub fn try_accept(&mut self) -> Result<Option<Stream>, Refused> {
        match self.rx.try_recv() {
            Ok(r) => {
                self.withdraw();
                r.map(Some)
            }
            Err(TryRecvError::Empty) if Instant::now() >= self.deadline => {
                self.withdraw();
                // the server may have taken it just before
                self.rx.try_recv().unwrap_or(Err(Refused::Expired)).map(Some)
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                self.withdraw();
                Err(Refused::Closed)
            }
        }
    }

    fn withdraw(&self) {
        self.pending.lock().open.remove(&self.token);
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for Invitation {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// The helper's side: reads the invitation at `path` and connects to collab
/// with it. A refusal is an error whose inner value is `Refused`.
pub fn connect(path: &Path) -> io::Result<Stream> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines();
    let (Some(sock), Some(token), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "The invitation file is malformed."));
    };
    let mut stream = ipc::connect(Path::new(sock))?;
    writeln!(stream, "collab-inbox {VERSION} {token}")?;
    ipc::read_timeout(&stream, Some(ANSWER_WAIT))?;
    let answer = read_line(&mut stream)?;
    ipc::read_timeout(&stream, None)?;
    if answer == ACCEPTED {
        return Ok(stream);
    }
    let refused = answer.strip_prefix(REFUSED).and_then(|r| Refused::ALL.into_iter().find(|k| k.text() == r));
    Err(match refused {
        Some(r) => io::Error::new(io::ErrorKind::PermissionDenied, r),
        None => io::Error::new(io::ErrorKind::InvalidData, "collab gave an unknown answer."),
    })
}

/// The answer's line, read a byte at a time: what follows it is the main
/// process's, not this reader's.
fn read_line(stream: &mut Stream) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    while line.len() < 128 {
        match stream.read(&mut byte)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            _ if byte[0] == b'\n' => return Ok(String::from_utf8_lossy(&line).into_owned()),
            _ => line.push(byte[0]),
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "collab's answer is too long."))
}

/// Removes the invitation files a collab that stopped left in `data`.
pub(crate) fn sweep(data: &Path) {
    let Ok(entries) = std::fs::read_dir(data) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(FILE_PREFIX) && name.ends_with(FILE_SUFFIX) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).map_err(|_| io::Error::other("The system gave no randomness."))?;
    Ok(b)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Token> {
    let mut t = [0u8; 32];
    if s.len() != 64 {
        return None;
    }
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(t)
}

#[cfg(test)]
mod tests;
