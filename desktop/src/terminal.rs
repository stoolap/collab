//! One bounded TSP byte stream over an app-local channel.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tauri::ipc::{Channel, InvokeResponseBody};
use tern_sdk::term::{Terminal, Waker};

const FRAMES: usize = 64;
const BYTES: usize = 8 << 20;
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    closed: bool,
    awake: bool,
    input: VecDeque<Vec<u8>>,
    input_bytes: usize,
    offset: usize,
    pending: VecDeque<usize>,
    pending_bytes: usize,
    delivery_deadline: Option<Instant>,
    abandoned_bytes: usize,
    delivered: u64,
}

pub struct Peer {
    state: Mutex<State>,
    ready: Condvar,
    waker: Waker,
}

impl Peer {
    pub fn new(channel: Channel) -> io::Result<(Arc<Self>, ChannelTerminal, Wake)> {
        let peer = Arc::new(Self { state: Mutex::default(), ready: Condvar::new(), waker: Waker::new()? });
        let wake = {
            let peer = peer.clone();
            Arc::new(move || {
                peer.lock().awake = true;
                peer.waker.wake();
                peer.ready.notify_all();
            })
        };
        Ok((peer.clone(), ChannelTerminal { peer, channel }, wake))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn close(&self) -> usize {
        self.close_locked(&mut self.lock())
    }

    pub fn is_open(&self) -> bool {
        !self.lock().closed
    }

    fn close_locked(&self, state: &mut State) -> usize {
        if state.closed {
            return state.abandoned_bytes;
        }
        // Tauri's large-payload path can retain frames until the WebView closes.
        let abandoned_bytes = state.pending.iter().filter(|&&size| size >= 1024).sum();
        *state = State { closed: true, abandoned_bytes, ..State::default() };
        self.waker.wake();
        self.ready.notify_all();
        abandoned_bytes
    }

    pub fn receive(&self, bytes: &[u8]) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        if bytes.is_empty() {
            return true;
        }
        if state.input.len() == FRAMES || bytes.len() > BYTES - state.input_bytes {
            return false;
        }
        state.input_bytes += bytes.len();
        state.input.push_back(bytes.to_vec());
        self.ready.notify_all();
        true
    }

    pub fn acknowledge(&self, delivered: u64) -> bool {
        let mut state = self.lock();
        if state.closed || delivered < state.delivered || delivered - state.delivered > state.pending.len() as u64 {
            return false;
        }
        // A healthy idle link has no deadline. A repeated count is only a probe.
        if state.delivery_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            self.close_locked(&mut state);
            return false;
        }
        if delivered == state.delivered {
            return true;
        }
        while state.delivered < delivered {
            if let Some(size) = state.pending.pop_front() {
                state.pending_bytes -= size;
            }
            state.delivered += 1;
        }
        state.delivery_deadline = (!state.pending.is_empty()).then(|| Instant::now() + DELIVERY_TIMEOUT);
        self.ready.notify_all();
        true
    }
}

pub struct ChannelTerminal {
    peer: Arc<Peer>,
    channel: Channel,
}

impl Drop for ChannelTerminal {
    fn drop(&mut self) {
        self.peer.close();
    }
}

impl Terminal for ChannelTerminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > BYTES {
            self.peer.close();
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Desktop frame exceeds the delivery window"));
        }
        let (mut state, wait) = self
            .peer
            .ready
            .wait_timeout_while(self.peer.lock(), DELIVERY_TIMEOUT, |s| !s.closed && (s.pending.len() == FRAMES || bytes.len() > BYTES - s.pending_bytes))
            .unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if wait.timed_out() {
            self.peer.close_locked(&mut state);
            return Err(io::ErrorKind::TimedOut.into());
        }
        state.delivery_deadline.get_or_insert_with(|| Instant::now() + DELIVERY_TIMEOUT);
        state.pending_bytes += bytes.len();
        state.pending.push_back(bytes.len());
        drop(state);
        self.channel.send(InvokeResponseBody::Raw(bytes.to_vec())).map_err(|err| {
            self.peer.close();
            io::Error::other(err)
        })
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let waiting = |s: &mut State| !s.closed && !s.awake && s.input.is_empty();
        let state = self.peer.lock();
        let mut state = match timeout {
            Some(timeout) => self.peer.ready.wait_timeout_while(state, timeout, waiting).unwrap_or_else(PoisonError::into_inner).0,
            None => self.peer.ready.wait_while(state, waiting).unwrap_or_else(PoisonError::into_inner),
        };
        if state.closed {
            return Ok(Some(0));
        }
        if std::mem::take(&mut state.awake) {
            return Ok(None);
        }
        let Some(input) = state.input.front() else { return Ok(None) };
        let start = state.offset;
        let n = buf.len().min(input.len() - start);
        buf[..n].copy_from_slice(&input[start..start + n]);
        if start + n == input.len() {
            state.input.pop_front();
            state.input_bytes -= start + n;
            state.offset = 0;
        } else {
            state.offset += n;
        }
        Ok(Some(n))
    }

    fn waker(&self) -> Option<Waker> {
        Some(self.peer.waker.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_has_a_credit_window_and_wakes_on_ack_or_close() {
        let (sent, frames) = std::sync::mpsc::channel();
        let channel = Channel::new(move |body| {
            let InvokeResponseBody::Raw(bytes) = body else { panic!("terminal sent JSON") };
            sent.send(bytes).unwrap();
            Ok(())
        });
        let (peer, mut terminal, wake) = Peer::new(channel).unwrap();
        wake();
        assert_eq!(terminal.read(&mut [0; 1], None).unwrap(), None);
        for n in 0..FRAMES {
            terminal.write(&[n as u8]).unwrap();
            assert_eq!(frames.recv().unwrap(), [n as u8]);
        }
        assert!(!peer.acknowledge(FRAMES as u64 + 1));

        let writer = std::thread::spawn(move || {
            terminal.write(&[255; 1024]).unwrap();
            terminal.write(b"next").unwrap_err().kind()
        });
        assert!(frames.recv_timeout(Duration::from_millis(20)).is_err());
        assert!(peer.acknowledge(1));
        assert_eq!(frames.recv_timeout(Duration::from_secs(1)).unwrap(), [255; 1024]);
        assert_eq!(peer.close(), 1024);
        assert_eq!(writer.join().unwrap(), io::ErrorKind::BrokenPipe);
        assert!(!peer.receive(b"stale"));
    }

    #[test]
    fn delivery_timeout_ends_only_that_terminal() {
        let (peer, mut terminal, _) = Peer::new(Channel::new(|_| Ok(()))).unwrap();
        for _ in 0..FRAMES {
            terminal.write(b"no ack").unwrap();
        }
        assert_eq!(terminal.write(b"full").unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(terminal.read(&mut [0; 1], None).unwrap(), Some(0));
        assert!(!peer.acknowledge(FRAMES as u64));
        let (fresh, mut terminal, _) = Peer::new(Channel::new(|_| Ok(()))).unwrap();
        assert!(fresh.receive(b"new hello"));
        let mut buf = [0; 16];
        let n = terminal.read(&mut buf, None).unwrap().unwrap();
        assert_eq!(&buf[..n], b"new hello");
        terminal.write(b"full frame").unwrap();
    }
}
