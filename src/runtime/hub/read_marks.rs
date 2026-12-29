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

//! How far each member has read: marks its read position, stores it once
//! its program has the messages, and sets it back when it has not.

use super::*;

/// A read mark dropped unwritten: slot, position before, epoch, the
/// changes its read carried.
pub(super) type Undone = (usize, i64, u64, Vec<Change>);

/// The read position a wake took (`Hub::mark_seen`), stored only once the
/// member's program wrote the wake: a collab that stops before the write
/// leaves the messages unread. A rewind or a new connection after the read
/// makes the mark stale: it then keeps and undoes nothing. A mark dropped
/// unwritten (a send cut or failed) makes the messages unread again.
pub struct ReadMark {
    hub: Arc<Hub>,
    /// The member's slot: slots stay, and a rename keeps its slot.
    pub(super) slot: usize,
    /// Its read has the messages after this one, up to `to`.
    from: i64,
    to: i64,
    epoch: u64,
    /// A read of the member's own (`Hub::mark_own_read`): it moves the
    /// position only once written.
    own: bool,
    done: bool,
    /// The changes to review its read carries: they are due again when
    /// the read is not written.
    changes: Vec<Change>,
}

impl ReadMark {
    /// The mark of a read that carries `changes` (`Hub::take_changes`).
    pub fn carrying(mut self, changes: Vec<Change>) -> Self {
        self.changes = changes;
        self
    }

    /// The program wrote the wake (true): store the position. Its write
    /// failed (false): the messages are unread again.
    pub fn written(mut self, wrote: bool) {
        // dropped unwritten, it sets the position back
        if !wrote {
            return;
        }
        self.done = true;
        // collab stopping: the messages stay unread
        let hub = self.hub.clone();
        let Some(mut st) = hub.marks_until(|| false) else { return };
        let st = &mut *st;
        let s = &mut st.agents[self.slot];
        let Some(to) = self.current(s) else { return };
        // a read with no message in it: its position is kept already
        if to <= s.kept {
            return;
        }
        match st.session.keep_seen(&s.name, to) {
            Ok(()) => self.kept(s, Some(to)),
            Err(e) => crate::log!("collab: storing @{}'s read position: {e}", s.name),
        }
    }

    /// Native OpenAI: keeps the wake's user `item` in conversation
    /// `session`, the background jobs `told` as taken by it, and the read
    /// position in one transaction. A stale mark keeps no position. False:
    /// `stop` came first, and nothing is kept. A false or failed keep
    /// leaves the messages unread.
    pub(crate) fn keep_native(self, session: &str, item: &serde_json::value::RawValue, told: &[&str], stop: impl Fn() -> bool) -> stoolap::Result<bool> {
        let hub = self.hub.clone();
        let Some(mut st) = hub.marks_until(&stop) else { return Ok(false) };
        if stop() || hub.is_stopping() {
            return Ok(false);
        }
        let st = &mut *st;
        let s = &mut st.agents[self.slot];
        let to = self.current(s);
        st.session.keep_item_seen(session, item, told, to.map(|to| (s.name.as_str(), to)))?;
        self.kept(s, to);
        Ok(true)
    }

    /// The position to store for the slot's `s`: none for a stale mark.
    /// A wake's never past one a failed wake set back to before `from`:
    /// its messages are not in this read. An own read has all since the
    /// member's last read.
    pub(super) fn current(&self, s: &Slot) -> Option<i64> {
        (s.epoch == self.epoch).then_some(if self.own || s.seen >= self.from { self.to } else { s.seen })
    }

    /// The store kept `to`, the mark's position for the slot's `s`.
    pub(super) fn kept(mut self, s: &mut Slot, to: Option<i64>) {
        self.done = true;
        if let Some(to) = to {
            s.kept = s.kept.max(to);
            s.seen = s.seen.max(to);
        }
    }
}

#[cfg(test)]
impl ReadMark {
    /// A mark on a hub of its own, for a test that needs one to send.
    pub(crate) fn test() -> Self {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let slot = hub.join("test").unwrap();
        hub.mark_seen(slot, 0, 0)
    }
}

impl Drop for ReadMark {
    fn drop(&mut self) {
        if !self.done {
            self.done = true;
            // an own read moved no position to set back, only its board
            // and changes come back
            let before = if self.own { i64::MAX } else { self.from };
            // never waits for `state`: a /stop that ended a wait for it
            // drops the mark while another may still hold it
            let changes = std::mem::take(&mut self.changes);
            self.hub.undone.lock().unwrap_or_else(|e| e.into_inner()).push((self.slot, before, self.epoch, changes));
            if let Ok(mut st) = self.hub.state.try_lock() {
                self.hub.undo_dropped(&mut st);
            }
        }
    }
}

impl Hub {
    /// `lock` for a read of a read position: what marks dropped
    /// meanwhile set back is set back first.
    fn marks(&self) -> MutexGuard<'_, State> {
        let mut st = self.lock();
        self.undo_dropped(&mut st);
        st
    }

    /// `marks`, but it gives up when `stop` says so or collab stops.
    pub(super) fn marks_until(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, State>> {
        let mut st = self.lock_until(&self.state, stop)?;
        self.undo_dropped(&mut st);
        Some(st)
    }

    /// Sets back the read positions of the marks dropped unwritten. The
    /// changes they carried are due again, in front and in their order, so
    /// one that came since stays after them; one replaced or reviewed since
    /// is not. The board their reads gave is not read: the next read has it
    /// whole.
    fn undo_dropped(&self, st: &mut State) {
        let mut undone = self.undone.lock().unwrap_or_else(|e| e.into_inner());
        if undone.is_empty() {
            return;
        }
        let mut again: Vec<Change> = Vec::new();
        for (slot, before, epoch, changes) in undone.drain(..) {
            let s = &mut st.agents[slot];
            if s.epoch == epoch {
                // a read of the member's own kept what it read
                s.seen = s.seen.min(before).max(s.kept);
            }
            s.board.clear();
            again.extend(changes);
        }
        drop(undone);
        again.retain(|c| !st.changes.iter().any(|n| n.0 == c.0) && st.session.task(c.0).is_ok_and(|t| t.is_some_and(|t| t.0 == "review")));
        st.changes.splice(0..0, again);
    }

    /// Records that the member in `slot` has read up to message `id`, in
    /// the database too: a collab killed or crashed stores no leave, and
    /// its members would read again all since they joined.
    pub fn set_seen(&self, slot: usize, id: i64) {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        if id <= s.kept {
            return;
        }
        s.kept = id;
        s.seen = s.seen.max(id);
        let name = s.name.clone();
        if let Err(e) = st.session.set_seen(&name, id) {
            crate::log!("collab: storing @{name}'s read position: {e}");
        }
    }

    /// Records that a wake for the member in `slot` read the messages after
    /// `since` up to `id`, here only: its program has not written the wake
    /// yet. The returned mark stores the position once the write is done,
    /// or sets it back to `since` if the write failed.
    pub fn mark_seen(self: &Arc<Self>, slot: usize, since: i64, id: i64) -> ReadMark {
        self.mark_read(slot, since, id, false)
    }

    /// `mark_seen` for a read of the member's own: the next wake still
    /// reads its messages until the read is written.
    pub fn mark_own_read(self: &Arc<Self>, slot: usize, id: i64) -> ReadMark {
        self.mark_read(slot, 0, id, true)
    }

    fn mark_read(self: &Arc<Self>, slot: usize, from: i64, id: i64, own: bool) -> ReadMark {
        let mut st = self.marks();
        self.mark_read_locked(&mut st, slot, from, id, own)
    }

    pub(super) fn mark_read_locked(self: &Arc<Self>, st: &mut State, slot: usize, from: i64, id: i64, own: bool) -> ReadMark {
        let s = &mut st.agents[slot];
        if !own {
            s.seen = s.seen.max(id);
        }
        ReadMark { hub: self.clone(), slot, from, to: id, epoch: s.epoch, own, done: false, changes: Vec::new() }
    }

    /// Makes member `name`'s next connection read again the last `back`
    /// messages: it starts a conversation that has not read them.
    pub fn rewind(&self, name: &str, back: i64) {
        let to = (self.lock().next_msg - 1 - back).max(0);
        self.rewind_to(name, to);
    }

    /// Makes member `name`'s next connection read again what came after
    /// message `to` (/rewind: a conversation that had read only that far).
    pub fn rewind_to(&self, name: &str, to: i64) {
        let mut st = self.lock();
        let i = match st.agents.iter().position(|s| s.name == name) {
            Some(i) => i,
            None => {
                st.agents.push(Slot::new(name, false));
                st.agents.len() - 1
            }
        };
        let s = &mut st.agents[i];
        s.seen = s.seen.min(to);
        s.kept = s.kept.min(to);
        s.epoch += 1;
        s.rewind = Some(to);
    }

    /// Sets the read position a new connection in `slot` starts from: the
    /// stored one, or an earlier one `rewind` asked for. Returns it.
    pub fn start_seen(&self, slot: usize, stored: i64) -> i64 {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        s.seen = s.rewind.take().map_or(stored, |r| r.min(stored));
        s.kept = s.seen;
        s.epoch += 1;
        s.seen
    }

    /// The last message id the member in `slot` has read, with what wakes
    /// not written yet read for it.
    pub fn seen_at(&self, slot: usize) -> i64 {
        self.marks().agents[slot].seen
    }

    /// The last message id the member in `slot` has read for sure: not
    /// what a wake its program has not written yet read for it.
    pub fn kept_at(&self, slot: usize) -> i64 {
        self.lock().agents[slot].kept
    }

    /// The last message id member `name` has read, 0 if it never connected.
    pub fn seen(&self, name: &str) -> i64 {
        self.marks().agents.iter().find(|s| s.name == name).map_or(0, |s| s.seen)
    }
}
