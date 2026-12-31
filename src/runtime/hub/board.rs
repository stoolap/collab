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
            let State { session, board, pr_waits, stack_prs, open_polls, person, roster, agents, .. } = &mut *st;
            if self.pr_main_flow() {
                *pr_waits = Arc::new(session.pr_waits()?);
            }
            board.clear();
            let is_member = |name: &str| roster.as_ref().map_or_else(|| agents.iter().any(|s| s.name == name), |r| r.iter().any(|m| m == name));
            let tasks = session.board_for_person(board, person.as_deref().unwrap_or("the user"), is_member, pr_waits)?;
            if tasks == 0 && open_polls.is_empty() && stack_prs.board.is_empty() {
                board.push_str("(none)\n");
            }
            board.push_str(&stack_prs.board);
            for poll in open_polls {
                let voted = poll.voters.iter().filter(|&v| voters.contains(v)).count();
                let _ = writeln!(board, "poll {} (open, {voted} of {} voted) {}", poll.id, voters.len(), poll.question);
            }
            st.board_ok = true;
        }
        out.push_str(&st.board);
        Ok(())
    }

    pub(crate) fn stack_prs<T>(&self, f: impl FnOnce(&StackPrs) -> T) -> T {
        f(&self.lock().stack_prs)
    }

    /// Changes what collab knows of the stack's pull requests. A stop leaves
    /// it as it was.
    pub(crate) fn change_stack_prs(&self, stop: &dyn Fn() -> bool, change: impl FnOnce(&mut StackPrs)) {
        if let Some(mut st) = self.lock_until(&self.state, stop) {
            let before = st.stack_prs.board.clone();
            change(&mut st.stack_prs);
            st.board_ok &= st.stack_prs.board == before;
        }
    }

    /// Releases `branch`, whose pull request closed without a merge, and
    /// tells the group `body`.
    pub(crate) fn release_stack_branch(&self, branch: &crate::store::StackBranch, body: &str, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
        if let Some(st) = self.lock_until(&self.state, stop)
            && st.session.release_stack_branch(branch, st.next_msg, body)?
        {
            self.publish_locked(st, SYSTEM, "task", body, None, None, &About::default(), false);
        }
        Ok(())
    }

    /// Keeps why the stack waits for its move, and tells the group `body` if
    /// there is one.
    pub(crate) fn keep_stack_wait(&self, wait: &crate::store::StackWait, body: Option<&str>) -> stoolap::Result<()> {
        let st = self.lock();
        st.session.keep_stack_wait(wait, body.map(|body| (st.next_msg, body)))?;
        if let Some(body) = body {
            self.publish_locked(st, SYSTEM, "task", body, None, None, &About::default(), false);
        }
        Ok(())
    }

    /// Tells the group `body`, the notice of the stack's move `id`, once.
    pub(crate) fn tell_stack_move(&self, id: i64, body: &str) -> stoolap::Result<()> {
        let st = self.lock();
        if st.session.tell_stack_move(id, st.next_msg, body)? {
            self.publish_locked(st, SYSTEM, "task", body, None, None, &About::default(), false);
        }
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
