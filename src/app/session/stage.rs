//! `collab web serve` with no terminal, before its group runs. The start
//! steps run on the caller's thread and ask on the paired page. This stage's
//! own thread builds the page and answers `web` and `pair` meanwhile, so a
//! program can find the group and pair with it before the first step ends.
//! Every such start and restart passes through it: the group takes over the
//! same socket, Web listener, link, page and events.

use super::*;

/// How soon Ctrl+C and Enter are seen.
const TICK: Duration = Duration::from_millis(100);

/// What the group goes on with.
pub(super) struct Kept {
    pub link: browser_link::Link,
    pub tx: Sender<Ev>,
    pub rx: Receiver<Ev>,
    pub workers: EventWorkers,
}

/// Err: why there is no page.
type Ended = io::Result<(browser_link::Link, Receiver<Ev>)>;

pub(super) struct Stage {
    ended: Arc<AtomicBool>,
    tx: Sender<Ev>,
    workers: Option<EventWorkers>,
    thread: Option<thread::JoinHandle<Ended>>,
}

impl Stage {
    /// `door` is open and `link` has no page yet.
    pub(super) fn start(paths: &Paths, door: &server::Door, mut link: browser_link::Link, control: Control) -> io::Result<Self> {
        let _log = door.log.enter();
        let (tx, rx) = mpsc::channel::<Ev>();
        let mut workers = EventWorkers::default();
        workers.forward(door.asks().listen(), tx.clone(), Ev::Pairing)?;
        link.inbox.set_starting(true);
        link.request(&paths.data, Some(tx.clone()))?;
        let ended = Arc::new(AtomicBool::new(false));
        let (stop, wake, paths) = (ended.clone(), tx.clone(), paths.clone());
        let thread = crate::platform::log::spawn(thread::Builder::new().name("start stage".into()), move || {
            while !stop.load(Ordering::Acquire) {
                // The group's own events start after the stage.
                if let Ok(Ev::Pairing(ask)) = rx.recv_timeout(TICK) {
                    link.answer(ask, &paths.data, Some(wake.clone()));
                }
                if link.interrupted() {
                    control.stop();
                }
                // With no page there is nothing to pair with, and nobody to
                // answer the step that waits: the start ends with this error.
                if let Err(error) = link.update(&paths.data, &paths.root, Some(&wake)) {
                    if !link.listening() {
                        control.stop();
                        return Err(error);
                    }
                    link.failed(&error);
                }
            }
            Ok((link, rx))
        })?;
        Ok(Self { ended, tx, workers: Some(workers), thread: Some(thread) })
    }

    /// The page failed: `end` says why.
    pub(super) fn failed(&self) -> bool {
        self.thread.as_ref().is_some_and(thread::JoinHandle::is_finished)
    }

    fn join(&mut self) -> Option<Ended> {
        self.ended.store(true, Ordering::Release);
        let _ = self.tx.send(Ev::Redraw);
        let thread = self.thread.take()?;
        Some(thread.join().unwrap_or_else(|_| Err(io::Error::other("The start stage panicked."))))
    }

    /// Hands everything over: a request that still waits goes with the link or the events.
    pub(super) fn end(mut self) -> io::Result<Kept> {
        let (Some(joined), Some(workers)) = (self.join(), self.workers.take()) else { return Err(io::Error::other("The start stage ended twice.")) };
        let (link, rx) = joined?;
        link.inbox.set_starting(false);
        Ok(Kept { link, tx: self.tx.clone(), rx, workers })
    }
}

/// A start that failed: the page, its build and the waiting requests end.
impl Drop for Stage {
    fn drop(&mut self) {
        drop(self.join());
    }
}

#[cfg(test)]
pub(crate) mod tests;
