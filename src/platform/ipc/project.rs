//! The private pipe between the desktop app and the process of one project.
//! The pipe is the project, so a record names a page and a request, no
//! project. The end of the process is known from the process, not from here:
//! a copy of an end in another process can hold back the end of the stream.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

mod ends;
#[cfg(unix)]
pub use ends::relay;
pub use ends::{claim, claim_worker, start, supervise_worker};

/// The only layout that every version keeps: this mark, one length byte and
/// the version's text. Both sides send it first and wait for nothing.
const MARK: [u8; 8] = *b"\0collab\n";
const HEADER: usize = 24;
/// File bodies go in parts of this size, so that a stop or a frame passes them.
const PART: usize = 64 << 10;
const FRAMES: usize = 64;
const FRAME_BYTES: usize = 8 << 20;
const MESSAGE_BYTES: usize = 1 << 20;
const CONTROLS: usize = 256;
// A burst of notices must leave space for close, file retirement and outcome.
const NOTICES: usize = CONTROLS / 2;
pub const SLOTS: usize = 4;
pub const SUPERVISOR_ARG: &str = "--desktop-supervisor";
pub const WORKER_ARG: &str = "--desktop-worker";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    // To the project.
    Attach = 1,
    Detach,
    Input,
    /// The count of frames the page showed, as a little-endian u64.
    Credit,
    Request,
    CancelRequest,
    Stop,
    ForceStop,
    // To the desktop.
    /// Empty: project startup completed and the file service is ready.
    Running = 32,
    Frame,
    Reply,
    /// The page's file requests end: the project canceled or closed them.
    FilesEnded,
    /// The whole ProjectStatus, in JSON. Only the last one matters.
    Status,
    /// JSON (id, title). A full control queue can drop a notice, not stop a project.
    TaskFinished,
    /// Intent after cleanup: one byte (0 = stop, 1 = restart). The owner
    /// must also see a successful process exit before it acts on this record.
    Outcome,
    /// Empty. The first local startup decision needs the project window.
    StartupPending,
    /// Empty. The child ended this page, not the project.
    PageEnded,
    /// The notice's text in JSON: every member finished its turn. A full
    /// control queue can drop it.
    Idle,
}

impl Kind {
    fn read(byte: u8) -> Option<Self> {
        use Kind::*;
        [
            Attach,
            Detach,
            Input,
            Credit,
            Request,
            CancelRequest,
            Stop,
            ForceStop,
            Running,
            Frame,
            Reply,
            FilesEnded,
            Status,
            TaskFinished,
            Outcome,
            StartupPending,
            PageEnded,
            Idle,
        ]
        .into_iter()
        .find(|kind| *kind as u8 == byte)
    }

    fn limit(self) -> usize {
        match self {
            Kind::Input | Kind::Frame => FRAME_BYTES,
            Kind::Request | Kind::Reply => PART,
            _ => MESSAGE_BYTES,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    /// The file slot of `Request`, `CancelRequest` and `Reply`; else 0.
    pub slot: u8,
    first: bool,
    last: bool,
    pub page: u64,
    pub request: u64,
    pub body: Vec<u8>,
}

impl Record {
    pub fn new(kind: Kind, page: u64, body: Vec<u8>) -> Self {
        Self { kind, slot: 0, first: true, last: true, page, request: 0, body }
    }

    fn header(&self) -> [u8; HEADER] {
        header(self.kind, self.slot, self.first, self.last, self.page, self.request, self.body.len())
    }
}

fn header(kind: Kind, slot: u8, first: bool, last: bool, page: u64, request: u64, len: usize) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..3].copy_from_slice(&[kind as u8, slot, u8::from(first) | u8::from(last) << 1]);
    // Every body is at most FRAME_BYTES.
    bytes[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    bytes[8..16].copy_from_slice(&page.to_le_bytes());
    bytes[16..].copy_from_slice(&request.to_le_bytes());
    bytes
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub struct Reader<R>(R);

impl<R: Read> Reader<R> {
    /// Read the other side's version before any record. Another version is
    /// an error that tells the person what to do.
    pub fn open(input: R) -> io::Result<Self> {
        Self::open_as(input, env!("CARGO_PKG_VERSION"))
    }

    fn open_as(mut input: R, version: &str) -> io::Result<Self> {
        let mut mark = [0; MARK.len() + 1];
        input.read_exact(&mut mark)?;
        if mark[..MARK.len()] != MARK {
            return Err(invalid("The project process did not identify itself"));
        }
        let mut other = vec![0; mark[MARK.len()].into()];
        input.read_exact(&mut other)?;
        if other != version.as_bytes() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "Collab was updated. Restart Collab."));
        }
        Ok(Self(input))
    }

    /// The next record. None: the stream ended between two records.
    pub fn record(&mut self) -> io::Result<Option<Record>> {
        let mut head = [0; HEADER];
        loop {
            match self.0.read(&mut head[..1]) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // Linux ends a socket so when the other side left something unread.
                // Every byte it sent came before this.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        self.0.read_exact(&mut head[1..])?;
        let number = |at: usize| u64::from_le_bytes(head[at..at + 8].try_into().expect("eight bytes"));
        let kind = Kind::read(head[0]).ok_or_else(|| invalid("Unknown project record"))?;
        let len = u32::from_le_bytes(head[4..8].try_into().expect("four bytes")) as usize;
        if usize::from(head[1]) >= SLOTS || head[2] > 3 || head[3] != 0 || len > kind.limit() {
            return Err(invalid("Invalid project record"));
        }
        let mut body = vec![0; len];
        self.0.read_exact(&mut body)?;
        Ok(Some(Record { kind, slot: head[1], first: head[2] & 1 != 0, last: head[2] & 2 != 0, page: number(8), request: number(16), body }))
    }
}

/// A file request or a file reply, whole again.
#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub page: u64,
    pub request: u64,
    pub head: Vec<u8>,
    pub body: Vec<u8>,
}

impl Message {
    fn id(&self) -> (u64, u64) {
        (self.page, self.request)
    }
}

/// Join the parts of the file messages, one at a time in each slot.
#[derive(Default)]
pub struct Parts([Option<Message>; SLOTS]);

impl Parts {
    /// Take one `Request` or `Reply` record. A first part drops the slot's
    /// unfinished message; a part of a dropped message is ignored.
    pub fn push(&mut self, record: Record, limit: usize) -> io::Result<Option<Message>> {
        let slot = &mut self.0[usize::from(record.slot)];
        if record.first {
            *slot = Some(Message { page: record.page, request: record.request, head: record.body, body: Vec::new() });
        } else {
            let Some(message) = slot.as_mut().filter(|m| m.id() == (record.page, record.request)) else { return Ok(None) };
            if record.body.len() > limit - message.body.len() {
                return Err(invalid("A project file message exceeds its limit"));
            }
            message.body.extend_from_slice(&record.body);
        }
        Ok(if record.last { slot.take() } else { None })
    }

    /// Take one `CancelRequest` record. A newer message in the slot goes on.
    pub fn cancel(&mut self, record: &Record) {
        self.0[usize::from(record.slot)].take_if(|m| m.id() == (record.page, record.request));
    }
}

struct Outgoing {
    kind: Kind,
    message: Message,
    /// The bytes of the body already sent. None: the head was not sent.
    sent: Option<usize>,
}

#[derive(Default)]
struct State {
    closed: bool,
    finished: bool,
    control: VecDeque<Record>,
    status: Option<Record>,
    credit: Option<Record>,
    page_ended: Option<Record>,
    screen: VecDeque<Record>,
    screen_bytes: usize,
    /// Pages up to this one send no more frames or input.
    retired: u64,
    files: [Option<Outgoing>; SLOTS],
    turn: usize,
}

/// What waits for the one thread that writes. Control records and the last
/// status and credit pass the screen; the screen passes the files.
#[derive(Clone, Default)]
pub struct Queue(Arc<(Mutex<State>, Condvar)>);

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self) -> io::Result<MutexGuard<'_, State>> {
        let state = self.lock();
        if state.closed || state.finished { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(state) }
    }

    /// Queue a record that is no frame, input or file part. It never waits:
    /// a full queue means that the other side reads no more, and closes it.
    pub fn send(&self, record: Record) -> io::Result<()> {
        if record.body.len() > record.kind.limit() || matches!(record.kind, Kind::Frame | Kind::Input | Kind::Request | Kind::Reply) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = self.open()?;
        match record.kind {
            Kind::Status => state.status = Some(record),
            Kind::Credit => state.credit = Some(record),
            Kind::PageEnded => {
                // The newest page has the only closure the desktop can still need.
                if state.page_ended.as_ref().is_none_or(|old| old.page < record.page) {
                    state.page_ended = Some(record);
                }
            }
            Kind::TaskFinished | Kind::Idle if state.control.len() >= NOTICES => return Err(io::ErrorKind::WouldBlock.into()),
            _ if state.control.len() == CONTROLS => {
                drop(state);
                self.close();
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            _ => state.control.push_back(record),
        }
        self.0.1.notify_all();
        Ok(())
    }

    /// Queue a frame or input. With a full window, wait at most `wait` for
    /// room. `retire` and `close` end the wait at once.
    pub fn send_screen(&self, kind: Kind, page: u64, body: Vec<u8>, wait: Duration) -> io::Result<()> {
        if body.len() > FRAME_BYTES || !matches!(kind, Kind::Frame | Kind::Input) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let blocked = |s: &mut State| !s.closed && !s.finished && page > s.retired && (s.screen.len() == FRAMES || body.len() > FRAME_BYTES - s.screen_bytes);
        let (mut state, waited) = self.0.1.wait_timeout_while(self.lock(), wait, blocked).unwrap_or_else(PoisonError::into_inner);
        if state.closed || state.finished {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if page <= state.retired {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if waited.timed_out() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        state.screen_bytes += body.len();
        state.screen.push_back(Record::new(kind, page, body));
        self.0.1.notify_all();
        Ok(())
    }

    /// End a page: drop what it still had to send and wake its senders.
    pub fn retire(&self, page: u64) {
        let mut state = self.lock();
        state.retired = state.retired.max(page);
        let retired = state.retired;
        state.screen.retain(|record| record.page > retired);
        state.screen_bytes = state.screen.iter().map(|record| record.body.len()).sum();
        for slot in &mut state.files {
            if slot.as_ref().is_some_and(|file| file.message.page <= retired) {
                *slot = None;
            }
        }
        self.0.1.notify_all();
    }

    /// Queue a file request or reply. It replaces the older one the slot still
    /// sends. One of a retired page, or older than the slot's, is refused.
    pub fn send_file(&self, kind: Kind, slot: u8, message: Message) -> io::Result<()> {
        if usize::from(slot) >= SLOTS || message.head.len() > PART || !matches!(kind, Kind::Request | Kind::Reply) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = self.open()?;
        let retired = message.page <= state.retired;
        let current = &mut state.files[usize::from(slot)];
        if retired || current.as_ref().is_some_and(|file| file.message.id() > message.id()) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        *current = Some(Outgoing { kind, message, sent: None });
        self.0.1.notify_all();
        Ok(())
    }

    /// Stop sending this request and tell the project. The record comes
    /// after every part already sent. A newer request in the slot goes on.
    pub fn cancel_file(&self, slot: u8, page: u64, request: u64) -> io::Result<()> {
        self.open()?.files.get_mut(usize::from(slot)).ok_or(io::ErrorKind::InvalidInput)?.take_if(|file| file.message.id() == (page, request));
        self.send(Record { slot, request, ..Record::new(Kind::CancelRequest, page, Vec::new()) })
    }

    /// Take no more records. `write_to` returns after it sends the queued ones.
    pub fn finish(&self) {
        self.lock().finished = true;
        self.0.1.notify_all();
    }

    /// Drop the queue and wake every sender. A write that the system holds
    /// ends with the other process: do not join `write_to` before that.
    pub fn close(&self) {
        *self.lock() = State { closed: true, ..State::default() };
        self.0.1.notify_all();
    }

    /// Send this side's version, then the records, on the caller's thread.
    pub fn write_to(&self, output: impl Write) -> io::Result<()> {
        self.write_to_notifying(output, |_| {})
    }

    /// Report the first write before the caller opens the project.
    pub fn write_to_notifying(&self, mut output: impl Write, hello: impl FnOnce(&io::Result<()>)) -> io::Result<()> {
        let version = env!("CARGO_PKG_VERSION");
        let mut buf = Vec::with_capacity(HEADER + PART);
        buf.extend_from_slice(&MARK);
        buf.push(u8::try_from(version.len()).expect("a short version"));
        buf.extend_from_slice(version.as_bytes());
        let mut result = output.write_all(&buf);
        hello(&result);
        while result.is_ok() {
            buf.clear();
            let Some(large) = self.take(&mut buf) else { break };
            result = output.write_all(&buf).and_then(|()| output.write_all(&large));
        }
        self.close();
        result
    }

    /// Wait for the next record and put it in `buf`. A body over `PART`
    /// comes back apart, to save its copy. None: the queue ended.
    fn take(&self, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            let s = &mut *state;
            let record = s.page_ended.take().or_else(|| s.control.pop_front()).or_else(|| s.status.take()).or_else(|| s.credit.take()).or_else(|| {
                let record = s.screen.pop_front()?;
                s.screen_bytes -= record.body.len();
                Some(record)
            });
            if let Some(record) = record {
                self.0.1.notify_all();
                buf.extend_from_slice(&record.header());
                if record.body.len() > PART {
                    return Some(record.body);
                }
                buf.extend_from_slice(&record.body);
                return Some(Vec::new());
            }
            if s.take_part(buf) {
                return Some(Vec::new());
            }
            if s.finished {
                return None;
            }
            state = self.0.1.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl State {
    /// One part of the next slot that has a file, so that the slots share the pipe.
    fn take_part(&mut self, buf: &mut Vec<u8>) -> bool {
        let Some(slot) = (0..SLOTS).map(|n| (self.turn + n) % SLOTS).find(|&n| self.files[n].is_some()) else { return false };
        self.turn = slot + 1;
        let Some(file) = &mut self.files[slot] else { return false };
        let Message { page, request, head, body } = &file.message;
        let first = file.sent.is_none();
        let from = file.sent.unwrap_or(0);
        let part = if first { &head[..] } else { &body[from..body.len().min(from + PART)] };
        let sent = if first { 0 } else { from + part.len() };
        let last = sent == body.len();
        buf.extend_from_slice(&header(file.kind, slot as u8, first, last, *page, *request, part.len()));
        buf.extend_from_slice(part);
        file.sent = Some(sent);
        if last {
            self.files[slot] = None;
        }
        true
    }
}

#[cfg(test)]
mod tests;
