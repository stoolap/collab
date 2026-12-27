//! Real shells in real ptys, without a page. Each test names its shell: the machine's own one can be any.

use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use std::{fs, thread};

use tauri::ipc::InvokeResponseBody;

use super::session::{BLOCK, EARLY, INPUT};
use super::*;

// Each has `Trial::new`, a shell with the prompt `trial$ `, and `alive`.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

const LIMIT: Duration = Duration::from_secs(20);

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// An interactive shell in a home of its own, and what its page would get.
struct Trial {
    session: Option<Session>,
    blocks: Receiver<Vec<u8>>,
    ended: Receiver<String>,
    left: Receiver<()>,
    asked: bool,
    seen: String,
    home: tempfile::TempDir,
}

impl Trial {
    fn run(home: tempfile::TempDir, command: CommandBuilder) -> Self {
        let (send, blocks) = channel();
        let output = Channel::new(move |body| {
            let InvokeResponseBody::Raw(bytes) = body else { panic!("the output is not binary") };
            let _ = send.send(bytes);
            Ok(())
        });
        let (send, ended) = channel();
        let page_ended = Channel::new(move |body| {
            let InvokeResponseBody::Json(end) = body else { panic!("the end is not JSON") };
            let _ = send.send(end);
            Ok(())
        });
        let (send, left) = channel();
        let flow = Flow::new(size(24, 80), output, page_ended).unwrap();
        let thread = session::start(flow.clone(), |_| Some(command), move || _ = send.send(())).unwrap();
        Self { session: Some(Session { id: 1, flow, thread }), blocks, ended, left, asked: false, seen: String::new(), home }
    }

    fn flow(&self) -> &Flow {
        &self.session.as_ref().unwrap().flow
    }

    /// Ask for a block as the page does, and wait for it.
    fn block(&mut self, time: Duration) -> Option<Vec<u8>> {
        if !self.asked {
            self.flow().next();
            self.asked = true;
        }
        let block = self.blocks.recv_timeout(time).ok()?;
        self.asked = false;
        #[cfg(windows)]
        self.answer(&block);
        Some(block)
    }

    #[track_caller]
    fn see(&mut self, text: &str) {
        let deadline = Instant::now() + LIMIT;
        while !self.seen.contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {:?}", self.seen);
            if let Some(block) = self.block(Duration::from_millis(50)) {
                self.seen.push_str(&String::from_utf8_lossy(&block));
            }
        }
    }

    fn type_in(&self, text: &str) {
        assert_eq!(self.flow().input(text.as_bytes()), Ok(true));
    }

    /// The process id between `<` and `>` that `line` prints. The typed line itself must not match.
    #[track_caller]
    fn printed_pid(&mut self, line: &str) -> String {
        self.seen.clear();
        self.type_in(&format!("{line}\r"));
        let found = |seen: &str| seen.split('<').filter_map(|part| part.split_once('>')).map(|(pid, _)| pid.to_owned()).find(|pid| pid.parse::<u32>().is_ok());
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(pid) = found(&self.seen) {
                self.see("trial$ ");
                return pid;
            }
            assert!(Instant::now() < deadline, "no process id in {:?}", self.seen);
            if let Some(block) = self.block(Duration::from_millis(50)) {
                self.seen.push_str(&String::from_utf8_lossy(&block));
            }
        }
    }

    /// How the page is told that the shell ended.
    fn end(&mut self) -> String {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Ok(end) = self.ended.try_recv() {
                return end;
            }
            assert!(Instant::now() < deadline, "the shell did not end");
            self.block(Duration::from_millis(20));
        }
    }

    /// Close the tab. No thread stays.
    fn close(&mut self) {
        let session = self.session.take().unwrap();
        session.flow.close();
        until("the thread of a closed session stayed", || session.thread.is_finished());
        assert!(self.ended.try_recv().is_err() && self.left.try_recv().is_err(), "a closed page was told of an end");
    }
}

#[test]
fn a_page_reaches_only_its_own_live_session() {
    let consoles = Consoles::default();
    let mut trials = [Trial::new(), Trial::new()];
    for (id, trial) in (1..).zip(&mut trials) {
        let session = trial.session.take().map(|session| Session { id, ..session });
        consoles.state().pages.insert(format!("console-{id}"), Page { dir: home(), name: "trial".into(), session });
    }
    assert!(consoles.flow("console-1", 1).is_ok() && consoles.flow("console-2", 2).is_ok());
    for (page, id) in [("console-1", 2), ("console-2", 1), ("console-1", 0), ("project-1", 1)] {
        assert_eq!(consoles.flow(page, id).err(), Some(CLOSED), "{page} reached session {id}");
    }
    // The page loads again.
    consoles.hang_up("console-1");
    assert_eq!(consoles.flow("console-1", 1).err(), Some(CLOSED));
    assert!(consoles.flow("console-2", 2).is_ok());
    consoles.stop();
}

fn vars<'a>(vars: &[(&'a str, &'a str)]) -> impl Iterator<Item = (OsString, OsString)> + use<'a> {
    vars.iter().map(|(name, value)| (name.into(), value.into())).collect::<Vec<_>>().into_iter()
}
