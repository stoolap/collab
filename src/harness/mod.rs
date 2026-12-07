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

//! The programs a member runs, each behind `Harness`: collab asks every
//! member the same, and a new program is one more module (semih #7507).
//! What each says back is read into `AgentEvent`s, which the rest of
//! collab reads alone.

pub mod claude;
pub mod codex;

use std::io::{self, BufRead, BufReader};
use std::sync::mpsc::Sender;

use serde_json::Value;

use crate::agents::AgentEvent;

/// Which program runs a member, by its model's company.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Claude,
    Codex,
}

impl Kind {
    /// What runs `model`, by its company: "openai/gpt-…" codex; any other,
    /// "anthropic/…" or a bare "opus", Claude Code (semih #7321).
    pub fn of(model: Option<&str>) -> Kind {
        match model {
            Some(m) if m.starts_with("openai/") => Kind::Codex,
            _ => Kind::Claude,
        }
    }
}

/// What a turn runs with, for a program that takes it with each turn.
pub struct Turn<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// Its plan waits for approval: the turn is in plan mode.
    pub planning: bool,
}

/// The person's answer to a permission request.
pub enum Answer<'a> {
    /// The call goes on as it was asked; `always` also allows it, with the
    /// program's suggested rules, for the rest of the session.
    Allow { input: &'a Value, suggestions: &'a Value, always: bool },
    /// It does not, and the member reads why.
    Deny(&'a str),
}

/// A member's running program, as collab drives it.
pub trait Harness: Send {
    /// A message of the group's or the person's, as a turn.
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()>;
    /// Compacts its conversation, a turn of its own.
    fn compact(&mut self) -> io::Result<()>;
    /// Stops the turn running.
    fn interrupt(&mut self) -> io::Result<()>;
    /// Its model from now; none: the program's own default.
    fn set_model(&mut self, model: Option<&str>) -> io::Result<()>;
    /// Its effort from now; none: the program's own default.
    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()>;
    /// Its permission mode from now: plan, or out of it.
    fn set_mode(&mut self, mode: &str) -> io::Result<()>;
    /// Answers its permission request `request_id`.
    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()>;
    /// Stops the shell `id` it runs in the background; a program that runs
    /// none has none to stop.
    fn stop_job(&mut self, _id: &str) -> io::Result<()> {
        Ok(())
    }
    /// Asks what fills its context, read as its turn's reply.
    fn ask_context(&mut self) -> io::Result<()> {
        Err(io::Error::other("this member's program cannot say what fills its context"))
    }
    /// Ends the process and what it started.
    fn kill(&mut self);
    /// Reaps the process once it ended.
    fn wait(&mut self);
}

/// Turns one process's stdout into events until it ends, each line by
/// `parse`: Claude Code's `events`, or a Codex member's reader.
pub fn read(stdout: impl io::Read, ix: usize, tx: Sender<(usize, AgentEvent)>, mut parse: impl FnMut(Value) -> Vec<AgentEvent>) {
    let mut r = BufReader::with_capacity(256 << 10, stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        for e in parse(m) {
            if tx.send((ix, e)).is_err() {
                return;
            }
        }
    }
    let _ = tx.send((ix, AgentEvent::Exited));
}
