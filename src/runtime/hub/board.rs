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

//! The board of open tasks and polls: builds its text after a change, and
//! gives a member the whole of it only when its last read had another.

use super::*;

/// A read's board when it is as the reader's last read gave it.
pub const BOARD_UNCHANGED: &str = "(unchanged since your last read)\n";

impl Hub {
    /// Appends the task board to `out`, querying only after a change.
    pub fn board(&self, out: &mut String) -> stoolap::Result<()> {
        let mut st = self.lock();
        if !st.board_ok {
            let voters = poll_voters(&st);
            let State { session, board, pr_waits, open_polls, person, roster, agents, .. } = &mut *st;
            if self.pr_main_flow() {
                *pr_waits = Arc::new(session.pr_waits()?);
            }
            board.clear();
            let is_member = |name: &str| roster.as_ref().map_or_else(|| agents.iter().any(|s| s.name == name), |r| r.iter().any(|m| m == name));
            if session.board_for_person(board, person.as_deref().unwrap_or("the user"), is_member, pr_waits)? == 0 && open_polls.is_empty() {
                board.push_str("(none)\n");
            }
            for poll in open_polls {
                let voted = poll.voters.iter().filter(|&v| voters.contains(v)).count();
                let _ = writeln!(board, "poll {} (open, {voted} of {} voted) {}", poll.id, voters.len(), poll.question);
            }
            st.board_ok = true;
        }
        out.push_str(&st.board);
        Ok(())
    }

    /// Appends the board to the read of the member in `slot`: whole, or one
    /// line when it is as that member's last read gave it.
    pub fn board_for(&self, slot: usize, out: &mut String) -> stoolap::Result<()> {
        let mut board = String::new();
        self.board(&mut board)?;
        let role = {
            let st = self.lock();
            role_of(&st.roles, &st.agents[slot].name)
        };
        self.mark_efforts(role, &mut board)?;
        let mut st = self.lock();
        let last = &mut st.agents[slot].board;
        if *last == board {
            out.push_str(BOARD_UNCHANGED);
        } else {
            out.push_str(&board);
            *last = board;
        }
        Ok(())
    }

    /// Member `name` no longer holds what it read (its context was
    /// compacted): its next read has the board whole.
    pub fn forget_board(&self, name: &str) {
        if let Some(s) = self.lock().agents.iter_mut().find(|s| s.name == name) {
            s.board.clear();
        }
    }
}
