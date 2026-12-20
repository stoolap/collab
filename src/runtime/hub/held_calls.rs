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

//! Calls held back for new group messages. No database lock is needed to
//! discard them at the end of a member's turn or on /stop.

use serde_json::value::RawValue;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(crate) struct HeldCalls(Mutex<HashMap<String, Turn>>);

struct Turn {
    id: u64,
    calls: VecDeque<HeldCall>,
}

struct HeldCall {
    id: u64,
    tool: String,
    args: Box<RawValue>,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl HeldCalls {
    pub(crate) fn turn(&self, member: &str) -> u64 {
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(turn) = turns.get(member) {
            return turn.id;
        }
        let id = next_id();
        turns.insert(member.to_owned(), Turn { id, calls: VecDeque::new() });
        id
    }

    pub(crate) fn clear(&self, member: &str) {
        let turn = self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(member);
        drop(turn);
    }

    pub(crate) fn hold(&self, member: &str, turn: u64, tool: &str, args: &RawValue) -> Option<u64> {
        let args = args.to_owned();
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let turn = turns.get_mut(member).filter(|t| t.id == turn)?;
        if turn.calls.len() >= 8 {
            turn.calls.pop_front();
        }
        let id = next_id();
        turn.calls.push_back(HeldCall { id, tool: tool.to_owned(), args });
        Some(id)
    }

    pub(crate) fn take(&self, member: &str, turn: u64, tool: &str, id: u64) -> Option<Box<RawValue>> {
        let mut turns = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let turn = turns.get_mut(member).filter(|t| t.id == turn)?;
        let index = turn.calls.iter().position(|held| held.id == id && held.tool == tool)?;
        turn.calls.remove(index).map(|held| held.args)
    }
}
