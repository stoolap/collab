//! `web` and `pair` on the group's socket: whether a browser window can
//! open this group, and one pairing code for it. A code lets its holder act
//! as the person, so a process that collab started gets none. The code goes
//! from the screen's thread to the caller, and nowhere else.

use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use crate::platform::proc::SayOrigin;
pub(crate) use crate::rules::PAIRING as MEMBER;

const OTHER_GROUP: &str = "This request came from a process that another Collab group started, so it gets no pairing code: a code lets a browser act as the person. Ask the person to open the page from their own terminal.";
const UNKNOWN_CALLER: &str =
    "Collab cannot tell which program asks here, so it gives no pairing code this way. Use the code that the group's own screen shows.";
const NO_SCREEN: &str = "This group has no screen to pair with. Start it with `collab web serve`.";
pub(crate) const CLOSING: &str = "collab is closing";
const STOPPED: &str = "Collab gave no pairing code: the request was stopped, or a newer one took its place.";

/// One request for the screen's thread. A dropped `answer` tells the caller no.
pub(crate) struct Ask {
    /// A pairing code; else the state alone.
    pub code: bool,
    pub answer: Sender<Result<String, String>>,
}

#[derive(Default)]
pub(crate) struct Asks(OnceLock<Sender<Ask>>);

impl Asks {
    pub fn listen(&self) -> Receiver<Ask> {
        let (tx, rx) = mpsc::channel();
        let _ = self.0.set(tx);
        rx
    }

    /// Waits for the screen's answer. The build of a page can take long, so
    /// only `/stop`, a newer request and the group's end stop the wait.
    pub fn ask(&self, code: bool, stopping: impl Fn() -> bool) -> Result<String, String> {
        if stopping() {
            return Err(CLOSING.into());
        }
        let (answer, answered) = mpsc::channel();
        if self.0.get().is_none_or(|tx| tx.send(Ask { code, answer }).is_err()) {
            return Err(NO_SCREEN.into());
        }
        loop {
            match answered.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if !stopping() => {}
                Err(RecvTimeoutError::Timeout) => return Err(CLOSING.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(STOPPED.into()),
            }
        }
    }
}

/// Why a caller gets no code; none: it may have one. `origin` is None where
/// the system does not say who started it.
pub(crate) fn refused(origin: Option<SayOrigin>) -> Option<&'static str> {
    match origin {
        None => Some(UNKNOWN_CALLER),
        Some(SayOrigin::OwnGroup) => Some(MEMBER),
        Some(SayOrigin::OtherGroup) => Some(OTHER_GROUP),
        Some(SayOrigin::Person) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_member_and_an_unknown_caller_get_no_code() {
        assert_eq!(refused(Some(SayOrigin::OwnGroup)), Some(MEMBER));
        assert_eq!(refused(Some(SayOrigin::OtherGroup)), Some(OTHER_GROUP));
        assert_eq!(refused(Some(SayOrigin::Person)), None);
        // The system has no such process, so its query fails.
        assert_eq!(refused(crate::platform::proc::GroupProcess::default().say_origin(u32::MAX)), Some(UNKNOWN_CALLER));
    }

    #[test]
    fn a_wait_ends_with_the_group_and_with_a_dropped_request() {
        let asks = Asks::default();
        assert_eq!(asks.ask(true, || false), Err(NO_SCREEN.into()));
        let requests = asks.listen();
        assert_eq!(asks.ask(true, || true), Err(CLOSING.into()));
        assert!(requests.try_recv().is_err(), "a closing group starts nothing");

        let stopping = AtomicBool::new(false);
        std::thread::scope(|s| {
            let waiting = s.spawn(|| asks.ask(true, || stopping.load(Ordering::Acquire)));
            let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
            stopping.store(true, Ordering::Release);
            assert_eq!(waiting.join().unwrap(), Err(CLOSING.into()));
            drop(request);
        });
        std::thread::scope(|s| {
            let waiting = s.spawn(|| asks.ask(true, || false));
            drop(requests.recv_timeout(Duration::from_secs(5)).unwrap());
            assert_eq!(waiting.join().unwrap(), Err(STOPPED.into()));
        });
    }
}
