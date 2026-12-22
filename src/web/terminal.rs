//! Bounded byte queues between the SDK and one authenticated browser socket.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tern_sdk::Waker;
use tern_sdk::term::Terminal;

use super::wire::{self, BINARY, CLOSE, Frame};

pub(super) const LIMIT: usize = 8 << 20;
const MAX_ITEMS: usize = 1024;
pub(super) const SLOW: u16 = 4005;
/// How long a browser may take no byte before its connection ends.
const STALL: Duration = if cfg!(test) { Duration::from_millis(800) } else { Duration::from_secs(10) };
/// How long a frame may go on after another tab took the place of this one.
const REPLACED_WAIT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct State {
    input: VecDeque<Vec<u8>>,
    in_bytes: usize,
    offset: usize,
    output: VecDeque<Frame>,
    out_bytes: usize,
    closed: Option<u16>,
    group_end: Option<u16>,
    drain_until: Option<Instant>,
    awake: bool,
}

pub(super) struct Peer {
    state: Mutex<State>,
    input_ready: Condvar,
    output_ready: Condvar,
    /// The writer took a frame, or the peer closed.
    room: Condvar,
    waker: Waker,
}

pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Writes one frame. A slow link may take as long as it needs while bytes go
/// out. The end comes after `STALL` with none, or soon after the peer closed.
struct Progress<'a> {
    peer: &'a Peer,
    stream: &'a mut TcpStream,
    moved: Instant,
    end: Option<Instant>,
}

impl Write for Progress<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            let now = Instant::now();
            if self.end.is_none() {
                let state = self.peer.lock();
                self.end = state.closed.map(|_| state.drain_until.unwrap_or(now + REPLACED_WAIT));
            }
            if now >= self.end.unwrap_or(self.moved + STALL) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // The socket's write timeout is `IO_TICK`: a full socket returns here to look again.
            match self.stream.write(bytes) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                written => {
                    self.moved = Instant::now();
                    return written;
                }
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Peer {
    pub fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            state: Mutex::new(State::default()),
            input_ready: Condvar::new(),
            output_ready: Condvar::new(),
            room: Condvar::new(),
            waker: Waker::new()?,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn terminal(self: &Arc<Self>) -> (Box<dyn Terminal + Send>, Wake) {
        let peer = self.clone();
        let wake: Wake = Arc::new(move || {
            let mut state = peer.lock();
            peer.waker.wake();
            state.awake = true;
            peer.input_ready.notify_one();
        });
        (Box::new(SocketTerminal(self.clone())), wake)
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed.is_some()
    }

    fn end(&self, state: &mut State, code: u16) {
        if state.closed.is_some() && !(state.closed == Some(1000) && state.drain_until.is_some()) {
            return;
        }
        *state = State { closed: Some(code), ..State::default() };
        self.input_ready.notify_all();
        self.output_ready.notify_all();
        self.room.notify_all();
    }

    /// The first close reason wins, including when an unclaimed terminal is superseded.
    pub fn close(&self, code: u16) {
        self.end(&mut self.lock(), code);
    }

    pub fn group_closing(&self, code: u16) {
        self.lock().group_end = Some(code);
    }

    pub fn finish(&self, code: u16) {
        let mut state = self.lock();
        self.drain(&mut state, code);
    }

    fn finish_terminal(&self) {
        let mut state = self.lock();
        let code = state.group_end.unwrap_or(1000);
        self.drain(&mut state, code);
    }

    fn drain(&self, state: &mut State, code: u16) {
        if state.closed.is_some() && !(state.closed == Some(1000) && state.drain_until.is_some()) {
            return;
        }
        state.closed = Some(code);
        state.drain_until.get_or_insert_with(|| Instant::now() + wire::IO_TICK);
        state.input.clear();
        state.in_bytes = 0;
        self.input_ready.notify_all();
        self.output_ready.notify_all();
        self.room.notify_all();
    }

    pub fn receive(&self, bytes: Vec<u8>) -> bool {
        let mut state = self.lock();
        if state.closed.is_some() {
            return false;
        }
        if bytes.is_empty() {
            return true;
        }
        if state.input.len() >= MAX_ITEMS || bytes.len() > LIMIT - state.in_bytes {
            self.end(&mut state, SLOW);
            return false;
        }
        state.in_bytes += bytes.len();
        state.input.push_back(bytes);
        self.input_ready.notify_one();
        true
    }

    /// The network thread's small messages. Never waits.
    pub fn send(&self, opcode: u8, bytes: &[u8]) -> io::Result<()> {
        self.push(self.lock(), opcode, bytes)
    }

    /// The screen's output. A full queue waits for the browser: images and a
    /// scene can be more than the queue holds. The writer ends a wait for a
    /// browser that takes nothing.
    fn screen(&self, bytes: &[u8]) -> io::Result<()> {
        let full = |s: &mut State| s.closed.is_none() && (s.output.len() >= MAX_ITEMS || bytes.len() > LIMIT - s.out_bytes);
        let mut state = self.lock();
        if bytes.len() <= LIMIT {
            state = self.room.wait_while(state, full).unwrap_or_else(PoisonError::into_inner);
        }
        self.push(state, BINARY, bytes)
    }

    fn push(&self, mut state: MutexGuard<'_, State>, opcode: u8, bytes: &[u8]) -> io::Result<()> {
        if state.closed.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if state.output.len() >= MAX_ITEMS || bytes.len() > LIMIT - state.out_bytes {
            self.end(&mut state, SLOW);
            return Err(io::Error::other("The web screen stopped reading."));
        }
        state.out_bytes += bytes.len();
        state.output.push_back(Frame { opcode, data: bytes.to_vec() });
        self.output_ready.notify_one();
        Ok(())
    }

    /// Runs only on the network writer thread. The caller sets a socket write timeout.
    pub fn write_to(&self, mut stream: TcpStream) {
        loop {
            let data = {
                let state = self.lock();
                let mut state = self.output_ready.wait_while(state, |s| s.closed.is_none() && s.output.is_empty()).unwrap_or_else(PoisonError::into_inner);
                let now = Instant::now();
                if let Some(code) = state.closed
                    && (state.output.is_empty() || state.drain_until.is_none_or(|until| now >= until))
                {
                    drop(state);
                    let mut close = Progress { peer: self, stream: &mut stream, moved: now, end: Some(now + wire::IO_TICK) };
                    let _ = wire::write_frame(&mut close, CLOSE, &code.to_be_bytes());
                    break;
                }
                state.output.pop_front()
            };
            let Some(frame) = data else { continue };
            let mut progress = Progress { peer: self, stream: &mut stream, moved: Instant::now(), end: None };
            if wire::write_frame(&mut progress, frame.opcode, &frame.data).is_err() {
                self.close(SLOW);
                break;
            }
            let mut state = self.lock();
            if state.closed.is_none() || state.drain_until.is_some() {
                state.out_bytes -= frame.data.len();
                self.room.notify_all();
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
    }
}

struct SocketTerminal(Arc<Peer>);

impl Drop for SocketTerminal {
    fn drop(&mut self) {
        self.0.finish_terminal();
    }
}

impl Terminal for SocketTerminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.screen(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let ready = |s: &mut State| s.closed.is_none() && !s.awake && s.input.is_empty();
        let mut state = self.0.lock();
        if let Some(timeout) = timeout {
            let until = Instant::now() + timeout;
            while ready(&mut state) && Instant::now() < until {
                (state, _) = self.0.input_ready.wait_timeout(state, until.saturating_duration_since(Instant::now())).unwrap_or_else(PoisonError::into_inner);
            }
        } else {
            state = self.0.input_ready.wait_while(state, ready).unwrap_or_else(PoisonError::into_inner);
        }
        if state.closed.is_some() {
            return Ok(Some(0));
        }
        if std::mem::take(&mut state.awake) {
            return Ok(None);
        }
        let Some(front) = state.input.front() else { return Ok(None) };
        let start = state.offset;
        let n = buf.len().min(front.len() - start);
        buf[..n].copy_from_slice(&front[start..start + n]);
        if start + n == front.len() {
            state.in_bytes -= start + n;
            state.input.pop_front();
            state.offset = 0;
        } else {
            state.offset += n;
        }
        Ok(Some(n))
    }

    fn waker(&self) -> Option<Waker> {
        Some(self.0.waker.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waking_and_closing_interrupt_a_terminal_without_input() {
        let peer = Peer::new().unwrap();
        let (mut term, wake) = peer.terminal();
        wake();
        assert_eq!(term.read(&mut [0; 8], None).unwrap(), None);
        let (started, waiting) = std::sync::mpsc::channel();
        let (result, done) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            started.send(()).unwrap();
            result.send(term.read(&mut [0; 8], None).unwrap()).unwrap();
        });
        waiting.recv().unwrap();
        peer.close(4002);
        assert_eq!(done.recv_timeout(Duration::from_secs(1)).unwrap(), Some(0));
        reader.join().unwrap();
    }

    #[test]
    fn a_close_ends_a_screen_write_that_waits_for_room() {
        for end in [Peer::close, Peer::finish] {
            let peer = Peer::new().unwrap();
            let (mut term, _) = peer.terminal();
            term.write(&vec![1; LIMIT]).unwrap();
            let (result, done) = std::sync::mpsc::channel();
            let writer = std::thread::spawn(move || result.send(term.write(b"next").is_err()).unwrap());
            assert!(done.recv_timeout(Duration::from_millis(100)).is_err(), "a full queue waits");
            end(&peer, 4002);
            assert!(done.recv_timeout(Duration::from_secs(1)).unwrap());
            writer.join().unwrap();
        }
    }

    #[test]
    fn writes_are_bounded_and_closed_inputs_do_not_deliver_stale_bytes() {
        let peer = Peer::new().unwrap();
        let (mut term, _) = peer.terminal();
        assert!(peer.receive(b"older".to_vec()));
        let mut buf = [0; 2];
        assert_eq!(term.read(&mut buf, None).unwrap(), Some(2));
        assert_eq!(&buf, b"ol");
        term.write(&vec![1; LIMIT]).unwrap();
        assert!(peer.send(BINARY, b"full").is_err());
        assert_eq!(term.read(&mut buf, None).unwrap(), Some(0));
        assert!(!peer.receive(b"new".to_vec()));
        assert_eq!(peer.lock().closed, Some(SLOW));
    }
}
