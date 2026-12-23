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

//! Links a Steer message to Claude Code's queue and turn receipts.

use std::collections::BTreeSet;
use std::io;

use serde_json::{Value, json};

const MOVE: &str = "collab-steer:";
pub(super) const STOP: &str = "collab-steer-stop:";
/// The post of collab's own line to a running turn: no one's, so no queue
/// has it, and no command moves to the background for it.
const NOTE: i64 = i64::MIN;

pub(super) fn uuid() -> io::Result<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0; 16];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| io::Error::other("no system randomness"))?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    Ok(format!("{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"))
}

#[derive(Default)]
pub(super) struct State {
    bash: Vec<Bash>,
    has_agent: bool,
    permissions: BTreeSet<String>,
    pending: Vec<Message>,
    moving: bool,
    move_id: u64,
    fallback: Option<Fallback>,
    supported: bool,
    between_turns: bool,
    cancel_queued: bool,
    stop_again_used: bool,
    stop_result_seen: bool,
}

#[derive(Default)]
struct Bash {
    id: String,
    transfer: Transfer,
}

#[derive(Default)]
enum Transfer {
    #[default]
    Unregistered,
    Ready,
    Sent(u64),
    Answered,
}

#[derive(Default)]
struct Fallback {
    generation: Option<u64>,
    queued: Option<Value>,
    interrupted: bool,
}

struct Message {
    uuid: String,
    post: i64,
    line: Value,
    taken: bool,
    retried: bool,
    stopped_before_replay: bool,
    terminal_in_fallback: Option<bool>,
    user_stop: bool,
    stop_on_start: bool,
}

#[derive(Default)]
pub(super) struct Change {
    pub writes: Vec<Value>,
    pub taken: Vec<i64>,
    pub cancelled: Vec<i64>,
    pub refused: bool,
    pub drained: bool,
    pub stop_again: bool,
}

impl State {
    pub fn can_send(&self) -> bool {
        self.supported && (self.bash.iter().any(|b| !b.id.is_empty()) || self.has_agent) && self.permissions.is_empty() && self.fallback.is_none()
    }

    /// Whether a line of collab's own can join the turn: it comes with the
    /// next tool results.
    pub fn can_note(&self) -> bool {
        self.supported && self.fallback.is_none()
    }

    pub fn continues(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether a post waits that a running command moves aside for.
    fn waits(&self) -> bool {
        self.pending.iter().any(|m| !m.taken && m.post != NOTE)
    }

    pub fn noted(&mut self, uuid: String, line: Value) {
        self.push(uuid, NOTE, line);
    }

    pub fn sent(&mut self, uuid: String, post: i64, line: Value) -> Change {
        self.push(uuid, post, line);
        self.moving = true;
        let mut change = Change::default();
        self.move_ready(&mut change);
        change
    }

    fn push(&mut self, uuid: String, post: i64, line: Value) {
        self.pending.push(Message {
            uuid,
            post,
            line,
            taken: false,
            retried: false,
            stopped_before_replay: false,
            terminal_in_fallback: None,
            user_stop: false,
            stop_on_start: false,
        });
    }

    pub fn stop(&mut self) -> bool {
        self.moving = false;
        self.fallback = None;
        let mut queued = false;
        if !self.pending.iter().any(|message| message.user_stop) {
            self.stop_again_used = false;
            self.stop_result_seen = false;
        }
        for message in &mut self.pending {
            message.stopped_before_replay = false;
            message.terminal_in_fallback = None;
            if !message.taken {
                message.user_stop = true;
                queued = true;
            }
        }
        queued && self.cancel_queued
    }

    pub fn fallback_pending(&self) -> bool {
        self.fallback.as_ref().is_some_and(|f| f.generation.is_none()) && self.pending.iter().any(|m| m.stopped_before_replay && !m.taken)
    }

    pub fn fallback_sent(&mut self, generation: u64) {
        if let Some(fallback) = &mut self.fallback {
            fallback.generation = Some(generation);
        }
    }

    pub fn answered(&mut self, request: &str) {
        self.permissions.remove(request);
    }

    pub fn bash_started(&mut self, id: &str) {
        if id.is_empty() || self.bash.iter().any(|b| b.id == id) {
            return;
        }
        if let Some(bash) = self.bash.iter_mut().find(|b| b.id.is_empty()) {
            bash.id.push_str(id);
            bash.transfer = Transfer::Unregistered;
        } else {
            self.bash.push(Bash { id: id.into(), ..Bash::default() });
        }
    }

    pub fn bash_finished(&mut self, id: &str) {
        if let Some(bash) = self.bash.iter_mut().find(|b| b.id == id) {
            bash.id.clear();
        }
    }

    fn take(&mut self, uuid: &str, change: &mut Change) {
        if let Some(message) = self.pending.iter_mut().find(|m| m.uuid == uuid && !m.taken) {
            message.taken = true;
            if message.user_stop {
                if self.stop_result_seen && message.stop_on_start && !self.stop_again_used {
                    self.stop_again_used = true;
                    change.stop_again = true;
                }
            } else if !message.stopped_before_replay {
                change.taken.push(message.post);
            }
            self.between_turns = false;
            self.moving &= self.waits();
        }
    }

    fn move_ready(&mut self, change: &mut Change) {
        if !self.moving {
            return;
        }
        for bash in self.bash.iter_mut().filter(|b| !b.id.is_empty() && matches!(b.transfer, Transfer::Ready)) {
            self.move_id += 1;
            bash.transfer = Transfer::Sent(self.move_id);
            change.writes.push(json!({"type":"control_request", "request_id":format!("{MOVE}{}", self.move_id),
                "request":{"subtype":"background_tasks", "tool_use_id":bash.id}}));
        }
    }

    fn finish_fallback(&mut self, change: &mut Change) {
        let Some(fallback) = &mut self.fallback else { return };
        if !fallback.interrupted {
            return;
        }
        let Some(queued) = fallback.queued.take() else { return };
        self.fallback = None;
        self.pending.retain_mut(|message| {
            if !std::mem::take(&mut message.stopped_before_replay) {
                return true;
            }
            let terminal = message.terminal_in_fallback.take();
            if terminal == Some(false) {
                change.taken.push(message.post);
                return false;
            }
            if queued.as_array().is_some_and(|ids| ids.iter().any(|id| id == &message.uuid)) {
                if terminal == Some(true) {
                    change.cancelled.push(message.post);
                    return false;
                }
                if message.taken {
                    change.taken.push(message.post);
                }
            } else if let Ok(new_uuid) = uuid() {
                message.line["uuid"] = json!(new_uuid);
                message.uuid = new_uuid;
                message.taken = false;
                message.retried = true;
                change.writes.push(message.line.clone());
            }
            true
        });
        change.drained |= self.pending.is_empty() && std::mem::take(&mut self.between_turns);
    }

    pub fn observe(&mut self, m: &Value) -> Change {
        let mut change = Change::default();
        if m["parent_tool_use_id"].is_string() {
            return change;
        }
        match (m["type"].as_str(), m["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                self.supported = m["capabilities"]
                    .as_array()
                    .is_some_and(|caps| ["interrupt_receipt_v1", "msg_lifecycle_v1"].iter().all(|name| caps.iter().any(|c| c == *name)));
                self.cancel_queued = m["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|c| c == "interrupt_cancel_queued_v1"));
            }
            (Some("user"), _) if m["isReplay"] == true => {
                if let Some(uuid) = m["uuid"].as_str() {
                    self.take(uuid, &mut change);
                }
            }
            (Some("command_lifecycle"), _) if self.supported => {
                if let Some(uuid) = m["command_uuid"].as_str() {
                    match m["state"].as_str() {
                        Some("started") => self.take(uuid, &mut change),
                        Some("completed" | "cancelled") => {
                            if let Some(i) = self.pending.iter().position(|p| p.uuid == uuid) {
                                if self.pending[i].stopped_before_replay {
                                    self.pending[i].terminal_in_fallback = Some(m["state"] == "cancelled");
                                    return change;
                                }
                                let message = self.pending.remove(i);
                                if message.user_stop || m["state"] == "cancelled" {
                                    change.cancelled.push(message.post);
                                } else if !message.taken {
                                    change.taken.push(message.post);
                                }
                                self.moving &= self.waits();
                                change.drained = self.pending.is_empty() && std::mem::take(&mut self.between_turns);
                            }
                        }
                        _ => {}
                    }
                }
            }
            (Some("system"), Some("task_started")) if m["task_type"] == "local_bash" && m["is_backgrounded"] == false => {
                if let Some(bash) = m["tool_use_id"].as_str().filter(|id| !id.is_empty()).and_then(|id| self.bash.iter_mut().find(|b| b.id == id))
                    && matches!(bash.transfer, Transfer::Unregistered)
                {
                    bash.transfer = Transfer::Ready;
                    self.move_ready(&mut change);
                }
            }
            (Some("system"), Some("background_tasks_changed")) => {
                self.has_agent = m["tasks"].as_array().is_some_and(|tasks| tasks.iter().any(|task| task["task_type"] == "local_agent"));
            }
            (Some("control_request"), _) if m["request"]["subtype"] == "can_use_tool" => {
                if let Some(id) = m["request_id"].as_str() {
                    self.permissions.insert(id.into());
                }
            }
            (Some("control_cancel_request"), _) => {
                if let Some(id) = m["request_id"].as_str() {
                    self.answered(id);
                }
            }
            (Some("control_response"), _) => {
                let response = &m["response"];
                let id = response["request_id"].as_str().unwrap_or_default();
                if let Some(transfer) = id.strip_prefix(MOVE).and_then(|id| id.parse::<u64>().ok()) {
                    if let Some(bash) = self.bash.iter_mut().find(|b| !b.id.is_empty() && matches!(b.transfer, Transfer::Sent(id) if id == transfer)) {
                        bash.transfer = Transfer::Answered;
                        if self.moving && response["subtype"] == "error" && self.pending.iter().any(|m| !m.taken && !m.retried) {
                            self.moving = false;
                            self.fallback = Some(Fallback::default());
                            for message in self.pending.iter_mut().filter(|m| !m.taken && !m.retried) {
                                message.stopped_before_replay = true;
                            }
                            change.refused = true;
                        }
                    }
                } else if let Some(generation) = id.strip_prefix(STOP).and_then(|id| id.parse::<u64>().ok())
                    && let Some(fallback) = &mut self.fallback
                    && fallback.generation == Some(generation)
                    && response["subtype"] == "success"
                    && response["response"]["still_queued"].is_array()
                {
                    fallback.queued = Some(response["response"]["still_queued"].clone());
                    self.finish_fallback(&mut change);
                } else if id == "stop"
                    && response["subtype"] == "success"
                    && !self.stop_again_used
                    && let Some(queued) = response["response"]["still_queued"].as_array()
                {
                    for message in self.pending.iter_mut().filter(|m| m.user_stop && queued.iter().any(|id| id == &m.uuid)) {
                        message.stop_on_start = true;
                    }
                    if self.stop_result_seen && self.pending.iter().any(|m| m.taken && m.stop_on_start) {
                        self.stop_again_used = true;
                        change.stop_again = true;
                    }
                }
            }
            (Some("result"), _) => {
                for bash in &mut self.bash {
                    bash.id.clear();
                }
                self.permissions.clear();
                let done = m["user_message_uuids"].as_array();
                let interrupted = self.fallback.as_mut().is_some_and(|f| {
                    if f.generation.is_some() && m["is_error"] == true {
                        f.interrupted = true;
                    }
                    f.interrupted
                });
                self.pending.retain_mut(|message| {
                    if interrupted && message.stopped_before_replay {
                        return true;
                    }
                    let fallback_was_pending = std::mem::take(&mut message.stopped_before_replay);
                    if let Some(cancelled) = message.terminal_in_fallback.take() {
                        if cancelled {
                            change.cancelled.push(message.post);
                        } else {
                            change.taken.push(message.post);
                        }
                        return false;
                    }
                    // A normal user turn has no caller UUID. Its result can
                    // omit the list while a UUID-tagged Steer is still queued.
                    if done.map_or(self.supported && !message.taken, |ids| !ids.iter().any(|id| id == &message.uuid)) {
                        return true;
                    }
                    if message.user_stop {
                        change.cancelled.push(message.post);
                    } else if !message.taken || fallback_was_pending {
                        change.taken.push(message.post);
                    }
                    false
                });
                if interrupted {
                    self.finish_fallback(&mut change);
                } else {
                    self.fallback = None;
                }
                self.moving &= self.waits();
                self.between_turns = !self.pending.is_empty();
                self.stop_result_seen |= self.pending.iter().any(|m| m.user_stop);
                if !self.stop_again_used && self.pending.iter().any(|m| m.taken && m.stop_on_start) {
                    self.stop_again_used = true;
                    change.stop_again = true;
                }
                if self.pending.is_empty() {
                    self.fallback = None;
                }
            }
            _ => {}
        }
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut state = State::default();
        state.observe(&json!({"type":"system","subtype":"init","capabilities":["interrupt_receipt_v1","msg_lifecycle_v1"]}));
        state
    }

    fn ready(state: &mut State, id: &str) -> Change {
        state.observe(&json!({"type":"system","subtype":"task_started","task_type":"local_bash","tool_use_id":id,"is_backgrounded":false}))
    }

    #[test]
    fn transfers_only_top_level_bash_before_the_replay() {
        let mut state = state();
        assert!(!state.can_send());
        state.bash_started("one");
        assert!(state.can_send());
        assert!(state.sent("a".into(), 1, json!({})).writes.is_empty());
        assert!(ready(&mut state, "inner").writes.is_empty());
        assert_eq!(ready(&mut state, "one").writes[0]["request"]["tool_use_id"], "one");
        assert!(ready(&mut state, "one").writes.is_empty());
        state.bash_started("two");
        assert_eq!(ready(&mut state, "two").writes[0]["request"]["tool_use_id"], "two");
        assert_eq!(state.observe(&json!({"type":"user","isReplay":true,"uuid":"a"})).taken, [1]);
        state.bash_started("three");
        assert!(ready(&mut state, "three").writes.is_empty());
        assert!(state.continues());
        state.observe(&json!({"type":"result","user_message_uuids":["a"]}));
        assert!(!state.continues());
    }

    #[test]
    fn a_note_of_an_effort_moves_no_bash_and_a_stop_cancels_it() {
        let mut state = State::default();
        assert!(!state.can_note(), "a program that does not say what it took");
        state = self::state();
        // with no command running
        assert!(state.can_note() && !state.can_send());
        state.noted("n".into(), json!({}));
        state.bash_started("one");
        assert!(ready(&mut state, "one").writes.is_empty());
        // a post beside it moves the command, and none after it was taken
        assert_eq!(state.sent("p".into(), 1, json!({})).writes.len(), 1);
        assert_eq!(state.observe(&json!({"type":"user","isReplay":true,"uuid":"p"})).taken, [1]);
        state.bash_started("two");
        assert!(ready(&mut state, "two").writes.is_empty());
        state.stop();
        let ended = state.observe(&json!({"type":"command_lifecycle","state":"cancelled","command_uuid":"n"}));
        assert_eq!((ended.cancelled, ended.taken), (vec![NOTE], vec![]));
    }

    #[test]
    fn a_short_bash_that_finishes_before_registration_needs_no_move() {
        let mut state = state();
        state.bash_started("short");
        assert!(state.sent("p".into(), 1, json!({})).writes.is_empty());
        state.bash_finished("short");
        assert!(ready(&mut state, "short").writes.is_empty());
        assert_eq!(state.observe(&json!({"type":"result","user_message_uuids":["p"]})).taken, [1]);
        assert!(!state.continues());
    }

    #[test]
    fn explicit_failure_resends_only_what_is_missing_in_either_order() {
        for result_first in [true, false] {
            let mut state = state();
            state.bash_started("one");
            ready(&mut state, "one");
            for (n, id) in ["waiting", "missing", "taken"].into_iter().enumerate() {
                state.sent(id.into(), n as i64, json!({"uuid":id}));
            }
            state.observe(&json!({"type":"user","isReplay":true,"uuid":"taken"}));
            assert!(state.observe(&move_error(1)).refused);
            state.fallback_sent(10);
            let receipt =
                json!({"type":"control_response","response":{"subtype":"success","request_id":"collab-steer-stop:10","response":{"still_queued":["waiting"]}}});
            let result = if result_first {
                json!({"type":"result","is_error":true})
            } else {
                json!({"type":"result","is_error":true,"user_message_uuids":["old","taken","missing"]})
            };
            let (first, second) = if result_first { (&result, &receipt) } else { (&receipt, &result) };
            assert!(state.observe(first).writes.is_empty());
            assert!(state.observe(&json!({"type":"command_lifecycle","state":"cancelled","command_uuid":"missing"})).cancelled.is_empty());
            let outcome = state.observe(second);
            assert_eq!(outcome.writes.len(), 1);
            let new_id = outcome.writes[0]["uuid"].as_str().unwrap();
            assert_ne!(new_id, "missing");
            assert!(state.observe(second).writes.is_empty());
            assert!(state.continues());
            assert_eq!(state.observe(&json!({"type":"result","user_message_uuids":["waiting",new_id]})).taken, [0, 1]);
            assert!(!state.continues());
        }
    }

    fn move_error(id: u64) -> Value {
        json!({"type":"control_response","response":{"subtype":"error","request_id":format!("{MOVE}{id}")}})
    }

    #[test]
    fn a_late_transfer_error_cannot_cancel_the_next_turn() {
        let mut state = state();
        state.bash_started("bash");
        ready(&mut state, "bash");
        state.sent("a".into(), 1, json!({"uuid":"a"}));
        state.observe(&json!({"type":"result","user_message_uuids":["a"]}));
        // Reusing a tool id does not reuse the transfer request id.
        state.bash_started("bash");
        ready(&mut state, "bash");
        state.sent("b".into(), 2, json!({"uuid":"b"}));
        assert!(!state.observe(&move_error(1)).refused);
        assert!(state.observe(&move_error(2)).refused);
        assert!(!state.observe(&move_error(2)).refused);
    }

    #[test]
    fn a_natural_result_accounts_for_an_unlisted_uuid_without_replaying_it() {
        let mut state = state();
        state.bash_started("one");
        ready(&mut state, "one");
        state.sent("a".into(), 1, json!({"uuid":"a"}));
        assert!(state.observe(&move_error(1)).refused);
        state.fallback_sent(10);
        assert!(
            state
                .observe(
                    &json!({"type":"control_response","response":{"subtype":"success","request_id":"collab-steer-stop:10","response":{"still_queued":[]}}})
                )
                .writes
                .is_empty()
        );
        let done = state.observe(&json!({"type":"result","user_message_uuids":["old","a"]}));
        assert!(done.writes.is_empty());
        assert_eq!(done.taken, [1]);
        assert!(!state.continues());
    }

    #[test]
    fn an_error_after_replay_does_not_interrupt_and_a_lost_process_has_no_receipt() {
        let mut state = state();
        state.bash_started("one");
        ready(&mut state, "one");
        state.sent("a".into(), 1, json!({"uuid":"a"}));
        assert_eq!(state.observe(&json!({"type":"user","isReplay":true,"uuid":"a"})).taken, [1]);
        assert!(!state.observe(&move_error(1)).refused);
        state.sent("b".into(), 2, json!({"uuid":"b"}));
        assert!(state.observe(&Value::Null).taken.is_empty());
        assert!(state.continues());
    }

    #[test]
    fn explicit_stop_does_not_move_late_bash_and_old_results_clear_pending() {
        let mut state = state();
        state.observe(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_type":"local_agent","task_id":"agent"}]}));
        assert!(state.can_send());
        state.sent("a".into(), 1, json!({}));
        state.stop();
        state.bash_started("one");
        assert!(ready(&mut state, "one").writes.is_empty());
        assert!(state.observe(&json!({"type":"result"})).taken.is_empty());
        assert!(state.continues());
        state.observe(&json!({"type":"system","subtype":"init"}));
        assert_eq!(state.observe(&json!({"type":"result"})).cancelled, [1]);
        assert!(!state.continues());
    }

    #[test]
    fn lifecycle_is_not_a_turn_end_before_the_result() {
        let mut state = state();
        state.sent("a".into(), 1, json!({}));
        let event = |state: &str| json!({"type":"command_lifecycle","command_uuid":"a","state":state});
        assert!(state.observe(&event("queued")).taken.is_empty());
        assert_eq!(state.observe(&event("started")).taken, [1]);
        assert!(state.observe(&json!({"type":"user","isReplay":true,"uuid":"a"})).taken.is_empty());
        assert!(!state.observe(&event("completed")).drained);
        assert!(state.observe(&json!({"type":"result","user_message_uuids":["a"]})).taken.is_empty());
        assert!(!state.continues());
    }

    #[test]
    fn late_cancellation_drains_a_queued_message_without_replaying() {
        let mut state = state();
        state.sent("a".into(), 1, json!({}));
        assert!(state.observe(&json!({"type":"result"})).taken.is_empty());
        state.stop();
        let event = |state: &str| json!({"type":"command_lifecycle","command_uuid":"a","state":state});
        assert!(!state.observe(&event("unknown")).drained);
        let cancelled = state.observe(&event("cancelled"));
        assert_eq!(cancelled.cancelled, [1]);
        assert!(cancelled.drained);
        assert!(cancelled.writes.is_empty());
        assert!(!state.continues());
    }

    #[test]
    fn a_modern_stop_cancels_pending_steer_but_does_not_change_other_stops() {
        let mut state = state();
        state.observe(&json!({"type":"system","subtype":"init","capabilities":["interrupt_receipt_v1","msg_lifecycle_v1","interrupt_cancel_queued_v1"]}));
        assert!(!state.stop());
        state.sent("a".into(), 1, json!({}));
        assert!(state.stop());
        let cancelled = state.observe(&json!({"type":"command_lifecycle","command_uuid":"a","state":"cancelled"}));
        assert_eq!(cancelled.cancelled, [1]);
        assert!(!cancelled.drained);
        assert!(!cancelled.stop_again);
        assert!(!state.continues());
        assert!(!state.stop());
    }

    #[test]
    fn a_legacy_stop_cuts_at_most_one_more_turn_for_the_still_queued_uuid() {
        let mut state = state();
        state.sent("a".into(), 1, json!({}));
        assert!(!state.stop());
        let receipt = json!({"type":"control_response","response":{"subtype":"success","request_id":"stop","response":{"still_queued":["a"]}}});
        assert!(!state.observe(&receipt).stop_again);
        assert!(!state.observe(&json!({"type":"result"})).stop_again);
        assert!(state.continues());
        let start = json!({"type":"command_lifecycle","command_uuid":"a","state":"started"});
        let next = state.observe(&start);
        assert!(next.stop_again && next.taken.is_empty());
        assert!(!state.observe(&start).stop_again);
        assert!(!state.stop());
        assert!(!state.observe(&receipt).stop_again);
        let done = state.observe(&json!({"type":"result","is_error":true,"user_message_uuids":["a"]}));
        assert_eq!(done.cancelled, [1]);
        assert!(done.writes.is_empty());
        assert!(!state.continues());
    }
}
