use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use collab::platform::ipc::project::{Kind, Queue, Record};
use tern_sdk::term::{Terminal, Waker};

const FRAMES: usize = 64;
const BYTES: usize = 8 << 20;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct State {
    closed: bool,
    awake: bool,
    input: VecDeque<io::Cursor<Vec<u8>>>,
    input_bytes: usize,
    pending: VecDeque<usize>,
    pending_bytes: usize,
    deadline: Option<Instant>,
    credited: u64,
}

pub(super) struct Page {
    pub(super) id: u64,
    out: Queue,
    state: Mutex<State>,
    ready: Condvar,
    waker: Waker,
}

impl Page {
    pub(super) fn new(id: u64, out: Queue) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self { id, out, state: Mutex::default(), ready: Condvar::new(), waker: Waker::new()? }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn close(&self, notify_owner: bool) {
        {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            *state = State { closed: true, ..State::default() };
        }
        self.out.retire(self.id);
        if notify_owner {
            let _ = self.out.send(Record::new(Kind::PageEnded, self.id, Vec::new()));
        }
        self.ready.notify_all();
        self.waker.wake();
    }

    pub(super) fn is_open(&self) -> bool {
        !self.lock().closed
    }

    pub(super) fn wake(&self) {
        // First: the SDK reads again after a read that `awake` ended, unless
        // its waker says so. The wake would be lost and the page stay as it is.
        self.waker.wake();
        self.lock().awake = true;
        self.ready.notify_all();
    }

    pub(super) fn input(&self, bytes: Vec<u8>) -> bool {
        let mut state = self.lock();
        if state.closed || state.input.len() == FRAMES || bytes.len() > BYTES - state.input_bytes {
            return false;
        }
        if !bytes.is_empty() {
            state.input_bytes += bytes.len();
            state.input.push_back(io::Cursor::new(bytes));
            self.ready.notify_all();
        }
        true
    }

    pub(super) fn credit(&self, count: u64) -> bool {
        let mut state = self.lock();
        if state.closed
            || count < state.credited
            || count - state.credited > state.pending.len() as u64
            || state.deadline.is_some_and(|end| end <= Instant::now())
        {
            return false;
        }
        if count != state.credited {
            let used = (count - state.credited) as usize;
            let released: usize = state.pending.drain(..used).sum();
            state.pending_bytes -= released;
            state.credited = count;
            state.deadline = (!state.pending.is_empty()).then(|| Instant::now() + TIMEOUT);
            self.ready.notify_all();
        }
        true
    }
}

pub(super) struct PipeTerminal(pub(super) Arc<Page>);

impl Drop for PipeTerminal {
    fn drop(&mut self) {
        self.0.close(true);
    }
}

impl Terminal for PipeTerminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let page = &self.0;
        if bytes.len() > BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut state = page.lock();
        loop {
            if state.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let now = Instant::now();
            if state.deadline.is_some_and(|end| end <= now) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if state.pending.len() < FRAMES && bytes.len() <= BYTES - state.pending_bytes {
                state.deadline.get_or_insert(now + TIMEOUT);
                state.pending.push_back(bytes.len());
                state.pending_bytes += bytes.len();
                drop(state);
                return page.out.send_screen(Kind::Frame, page.id, bytes.to_vec(), TIMEOUT);
            }
            let wait = state.deadline.map_or(TIMEOUT, |end| end.saturating_duration_since(now));
            state = page.ready.wait_timeout(state, wait).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let page = &self.0;
        let wait = |s: &mut State| !s.closed && !s.awake && s.input.is_empty();
        let mut state = match timeout {
            Some(timeout) => page.ready.wait_timeout_while(page.lock(), timeout, wait).unwrap_or_else(PoisonError::into_inner).0,
            None => page.ready.wait_while(page.lock(), wait).unwrap_or_else(PoisonError::into_inner),
        };
        if state.closed {
            return Ok(Some(0));
        }
        if std::mem::take(&mut state.awake) {
            return Ok(None);
        }
        let Some(input) = state.input.front_mut() else { return Ok(None) };
        let n = input.read(buf)?;
        if input.position() == input.get_ref().len() as u64 {
            let size = input.get_ref().len();
            state.input.pop_front();
            state.input_bytes -= size;
        }
        Ok(Some(n))
    }

    fn waker(&self) -> Option<Waker> {
        Some(self.0.waker.clone())
    }
}

#[cfg(test)]
mod tests {
    use collab::platform::ipc::project::Reader;

    use super::*;

    /// A read that ends on `awake` goes back to the SDK, which reads again
    /// when its waker is not woken yet: that read would lose the wake.
    #[test]
    fn the_sdk_s_waker_is_woken_before_a_read_can_end() {
        let page = Page::new(1, Queue::default()).unwrap();
        let state = page.lock();
        let waking = std::thread::spawn({
            let page = page.clone();
            move || page.wake()
        });
        let end = Instant::now() + TIMEOUT;
        // the SDK keeps the flag to itself, but prints it
        while !format!("{:?}", page.waker).contains("woken: true") {
            assert!(Instant::now() < end, "the wake waits for the page's lock first");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!state.awake);
        drop(state);
        waking.join().unwrap();
        assert!(page.lock().awake);
    }

    #[test]
    fn only_a_child_owned_terminal_close_reports_the_page_once() {
        let out = Queue::default();
        let detached = Page::new(1, out.clone()).unwrap();
        detached.close(false);
        drop(PipeTerminal(detached));

        let ended = Page::new(2, out.clone()).unwrap();
        drop(PipeTerminal(ended.clone()));
        ended.close(true);
        assert!(!ended.is_open());

        out.finish();
        let mut bytes = Vec::new();
        out.write_to(&mut bytes).unwrap();
        let mut reader = Reader::open(bytes.as_slice()).unwrap();
        assert_eq!(reader.record().unwrap(), Some(Record::new(Kind::PageEnded, 2, Vec::new())));
        assert!(reader.record().unwrap().is_none());
    }
}
