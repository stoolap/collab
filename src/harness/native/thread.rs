// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! A native member as collab holds it: no process, a thread of its own
//! that runs each turn, told what to do on a channel. /stop sets its stop
//! flag, which the stream and a running command read, and cuts each send
//! still in the channel; its end ends the thread.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use super::plan::PLAN_ASK;
use super::run::{Answered, Live};
use crate::harness::{Answer, Harness, Turn};

/// What the thread is told.
pub enum Cmd {
    /// `seq` counts the sends and compacts: /stop cuts each one sent
    /// before it.
    Send {
        seq: u64,
        text: String,
        wake: Option<crate::runtime::hub::QuestionWake>,
        /// The member's read it carries, stored with its user item.
        read: Option<crate::runtime::hub::ReadMark>,
        model: Option<String>,
        effort: Option<String>,
        /// The person whose next message it guesses after the turn.
        suggest: Option<String>,
    },
    Model(Option<String>),
    Effort(Option<String>),
    Mode(String),
    Compact {
        seq: u64,
    },
}

/// A native member running: its thread, and what reaches it.
pub struct Handle {
    cmds: Option<Sender<Cmd>>,
    answers: Sender<Answered>,
    /// The running turn's stop, which the stream and a command read.
    stop: Arc<AtomicBool>,
    /// The stop of a guess at the person's next message: a new send,
    /// /stop and the member's end make it of no use.
    hint: Arc<AtomicBool>,
    /// The last send /stop cut; `ENDED` once the member ends. A send still
    /// in the channel then never runs.
    cut: Arc<AtomicU64>,
    /// Its mode as collab said last: a send's planning, or the mode set
    /// since. Its turn reads it at each call, so a plan approved during
    /// the turn lets the next call write.
    live: Arc<Live>,
    sent: u64,
    thread: Option<JoinHandle<()>>,
}

/// `cut` once the member ends: every send is cut, and the thread returns.
pub const ENDED: u64 = u64::MAX;

impl Handle {
    /// The member whose thread `thread` reads `cmds` and `answers`, and
    /// `stop`, `hint`, `cut` and `live`, which this sets.
    pub fn new(
        cmds: Sender<Cmd>,
        answers: Sender<Answered>,
        stop: Arc<AtomicBool>,
        hint: Arc<AtomicBool>,
        cut: Arc<AtomicU64>,
        live: Arc<Live>,
        thread: JoinHandle<()>,
    ) -> Self {
        Self { cmds: Some(cmds), answers, stop, hint, cut, live, sent: 0, thread: Some(thread) }
    }

    fn tell(&self, cmd: Cmd) -> io::Result<()> {
        self.cmds.as_ref().and_then(|c| c.send(cmd).ok()).ok_or_else(|| io::Error::other("the member has ended"))
    }

    fn queue_turn(
        &mut self,
        text: &str,
        turn: &Turn,
        wake: Option<crate::runtime::hub::QuestionWake>,
        read: Option<crate::runtime::hub::ReadMark>,
    ) -> io::Result<()> {
        self.sent += 1;
        // a guess still asked is of no use now
        self.hint.store(true, Ordering::SeqCst);
        // set here, in collab's order of sends and modes: a send still in
        // the channel takes no approval back
        self.live.planning.store(turn.planning, Ordering::SeqCst);
        self.tell(Cmd::Send {
            seq: self.sent,
            text: text.to_owned(),
            wake,
            read,
            model: turn.model.map(str::to_owned),
            effort: turn.effort.map(str::to_owned),
            suggest: turn.suggest.map(str::to_owned),
        })
    }
}

impl Harness for Handle {
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()> {
        self.queue_turn(text, turn, None, None)
    }

    fn send_question(&mut self, text: &str, turn: &Turn, wake: crate::runtime::hub::QuestionWake) -> io::Result<()> {
        self.queue_turn(text, turn, Some(wake), None)
    }

    fn send_read(&mut self, text: &str, turn: &Turn, wake: Option<crate::runtime::hub::QuestionWake>, read: crate::runtime::hub::ReadMark) -> io::Result<()> {
        self.queue_turn(text, turn, wake, Some(read))
    }

    fn compact(&mut self) -> io::Result<()> {
        self.sent += 1;
        self.hint.store(true, Ordering::SeqCst);
        self.tell(Cmd::Compact { seq: self.sent })
    }

    /// Stops the running turn and a guess after it, and cuts each send
    /// still in the channel.
    fn interrupt(&mut self) -> io::Result<()> {
        self.cut.fetch_max(self.sent, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        self.hint.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn hush(&mut self) {
        self.hint.store(true, Ordering::SeqCst);
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.tell(Cmd::Model(model.map(str::to_owned)))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.tell(Cmd::Effort(effort.map(str::to_owned)))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        // a plan approved: the running turn's next call reads it at once,
        // the mode first, as the turn's own may be plan
        if mode == "plan" {
            self.live.planning.store(true, Ordering::SeqCst);
        } else {
            *self.live.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mode.to_owned());
            self.live.planning.store(false, Ordering::SeqCst);
        }
        self.tell(Cmd::Mode(mode.to_owned()))
    }

    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()> {
        // a plan's Ask is no request: its turn has ended
        if request_id.starts_with(PLAN_ASK) {
            return Ok(());
        }
        let (refused, always) = match answer {
            Answer::Allow { always, .. } => (None, always),
            Answer::Deny(why) => (Some(why.to_owned()), false),
        };
        self.answers.send(Answered { id: request_id.to_owned(), refused, always }).map_err(|_| io::Error::other("the member has ended"))
    }

    /// Ends the turn and the thread: the stream and a running command see
    /// the stop at once; the thread runs no command still in the channel.
    fn kill(&mut self) {
        self.cut.store(ENDED, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        self.hint.store(true, Ordering::SeqCst);
        self.cmds = None;
    }

    fn wait(&mut self) -> bool {
        self.thread.take().is_none_or(|thread| thread.join().is_ok())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.kill();
    }
}
