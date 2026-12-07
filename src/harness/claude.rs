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

//! A Claude Code member: `claude -p` in stream-json, its messages a JSON
//! line each on its stdin.

use std::io::{self, Write};
use std::process::{Child, ChildStdin};

use serde_json::{Value, json};

use super::{Answer, Harness, Turn};

/// The /compact collab sends, with what its summary keeps: what is lost is
/// read again after it, at a cost (semih's token report, #6753).
const COMPACT: &str = "/compact Keep: the tasks you hold or review (ids, titles, state), your branch and what on it is not merged, \
review findings not yet fixed, decisions the group made, and the files and line ranges you were working in. \
Drop tool output already acted on.";

/// A Claude Code member's running process.
pub struct Claude {
    child: Child,
    /// Closed first as it is killed.
    stdin: Option<ChildStdin>,
}

impl Claude {
    pub fn new(child: Child, stdin: ChildStdin) -> Claude {
        Claude { child, stdin: Some(stdin) }
    }

    fn write(&mut self, msg: &Value) -> io::Result<()> {
        let Some(stdin) = &mut self.stdin else { return Err(io::Error::other("not running")) };
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()
    }
}

/// A user message: the group's, the person's, or a command of Claude
/// Code's alone in it (/compact, /context).
pub(crate) fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}})
}

/// Claude Code's request to switch a running process to `model`; none:
/// its own default.
pub(crate) fn set_model(model: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "model", "request": {"subtype": "set_model", "model": model.unwrap_or("default")}})
}

/// Claude Code's request to set a running process's effort; none: its own
/// default.
pub(crate) fn set_effort(effort: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "effort", "request": {"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}})
}

/// Claude Code's request to stop the background task `id`.
pub(crate) fn stop_task(id: &str) -> Value {
    json!({"type": "control_request", "request_id": "stop_task", "request": {"subtype": "stop_task", "task_id": id}})
}

fn interrupt() -> Value {
    json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}})
}

fn set_mode(mode: &str) -> Value {
    json!({"type": "control_request", "request_id": "mode", "request": {"subtype": "set_permission_mode", "mode": mode}})
}

/// The answer to a permission request: `always` also applies Claude Code's
/// suggested rules for the rest of the session.
fn answer(request_id: &str, answer: &Answer) -> Value {
    let response = match answer {
        Answer::Allow { input, suggestions, always } => {
            let mut r = json!({"behavior": "allow", "updatedInput": input});
            if *always && suggestions.as_array().is_some_and(|s| !s.is_empty()) {
                r["updatedPermissions"] = (*suggestions).clone();
            }
            r
        }
        Answer::Deny(message) => json!({"behavior": "deny", "message": message}),
    };
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}})
}

impl Harness for Claude {
    /// Its model and effort are its process's, set apart from turns.
    fn send(&mut self, text: &str, _: &Turn) -> io::Result<()> {
        self.write(&user(text))
    }

    /// Claude Code's command, alone in its message: the brief waits.
    fn compact(&mut self) -> io::Result<()> {
        self.write(&user(COMPACT))
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.write(&interrupt())
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.write(&set_model(model))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.write(&set_effort(effort))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.write(&set_mode(mode))
    }

    fn answer(&mut self, request_id: &str, a: Answer) -> io::Result<()> {
        self.write(&answer(request_id, &a))
    }

    fn stop_job(&mut self, id: &str) -> io::Result<()> {
        self.write(&stop_task(id))
    }

    /// A local command: no model call, its table is the reply.
    fn ask_context(&mut self) -> io::Result<()> {
        self.write(&user("/context"))
    }

    fn kill(&mut self) {
        self.stdin = None;
        crate::proc::kill_tree(&mut self.child);
    }

    fn wait(&mut self) {
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What collab wrote to Claude Code before the harness split, byte for
    /// byte: a changed message would be a changed prompt (semih #7517).
    #[test]
    fn claude_code_is_sent_what_it_was_before_the_split() {
        let line = |v: Value| v.to_string();
        assert_eq!(line(user("hi")), r#"{"type":"user","message":{"role":"user","content":"hi"}}"#);
        assert!(line(user(COMPACT)).starts_with(r#"{"type":"user","message":{"role":"user","content":"/compact Keep: the tasks you hold"#));
        assert_eq!(line(interrupt()), r#"{"type":"control_request","request_id":"stop","request":{"subtype":"interrupt"}}"#);
        assert_eq!(line(set_mode("auto")), r#"{"type":"control_request","request_id":"mode","request":{"subtype":"set_permission_mode","mode":"auto"}}"#);
        let (input, rules) = (json!({"command": "ls"}), json!([{"type": "addRules"}]));
        let allow = |always| Answer::Allow { input: &input, suggestions: &rules, always };
        assert_eq!(
            line(answer("r1", &allow(false))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"allow","updatedInput":{"command":"ls"}}}}"#
        );
        // always: the suggested rules too, when there are any
        assert_eq!(answer("r1", &allow(true))["response"]["response"]["updatedPermissions"], rules);
        let none = json!([]);
        let bare = Answer::Allow { input: &input, suggestions: &none, always: true };
        assert!(answer("r1", &bare)["response"]["response"].get("updatedPermissions").is_none());
        assert_eq!(
            line(answer("r1", &Answer::Deny("The user denied this in collab."))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"deny","message":"The user denied this in collab."}}}"#
        );
    }
}
