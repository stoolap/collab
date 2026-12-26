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

//! What came for the person: each ask, plan, failed turn and message is one
//! event, told once by a notification, whatever else already waits.

use std::borrow::Cow;
use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

/// Arrivals kept while no status is written.
const KEPT: usize = 16;

/// Where the person is, for the conversation open in My messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Seen {
    /// At the terminal, or at the page: it has the focus.
    #[default]
    Here,
    /// Tern shows the pane and had their last input. Tern does not say
    /// whether its window has the focus.
    Tern,
    Away,
}

#[derive(Default)]
pub(crate) struct News {
    /// The entries that came since the last status, by serial.
    arrived: Vec<u64>,
    /// The last event told, 0 for none: the time it was told, in
    /// milliseconds, so no two are the same after a restart either.
    pub(super) event: u64,
    /// The event is not yet written to Tern.
    fresh: bool,
    /// The entry that came while another one held the status, and that
    /// other one, by serial: it leads the text until one of them goes.
    lead: Option<(u64, u64)>,
    seen: Seen,
    /// The message read as it came in the conversation that Tern shows.
    pub(super) read_in_tern: Option<u64>,
    /// The last message or failed turn, for a local desktop project.
    last: Option<u64>,
    /// The post to scroll to in a conversation that was already open: its
    /// view keeps the place where it was. True for the page, false for Tern.
    pub(super) reveal: Option<(bool, u64)>,
    /// Until an input that the person made after the screen showed it.
    pub(super) returned: Option<ReadOnReturn>,
}

/// What was read because the person came back, with no input of theirs.
pub(super) struct ReadOnReturn {
    /// They came back to the page, not to Tern.
    pub(super) page: bool,
    /// The last event told at that time; none once its notice was clicked.
    pub(super) event: Option<u64>,
    /// By serial.
    unread: Vec<u64>,
    /// By post, of those brought back after a restart.
    restored: Vec<i64>,
    /// The first frame that shows them; none until it is drawn.
    pub(super) frame: Cell<Option<u64>>,
}

impl App {
    /// Entry `ix` now waits for the person.
    pub(super) fn arrived(&mut self, ix: usize) {
        if self.news.arrived.len() == KEPT {
            self.news.arrived.remove(0);
        }
        self.news.arrived.push(self.entries[ix].serial);
    }

    /// As `arrived`, for what a local desktop project's waits do not list.
    pub(super) fn arrived_unlisted(&mut self, ix: usize) {
        self.arrived(ix);
        self.news.last = Some(self.entries[ix].serial);
    }

    /// The message that waits though it was read: its conversation is still
    /// open where Tern shows it.
    pub(super) fn held_message(&mut self) -> Option<usize> {
        let Some(open) = self.holding() else {
            // its conversation left, however: Tern's wait is over for good
            self.surface.held = None;
            self.news.read_in_tern = None;
            return None;
        };
        Some(self.news.read_in_tern.and_then(|serial| self.entry_index(serial)).unwrap_or(open))
    }

    fn failure(&self, ix: usize) -> Option<(usize, &'static str)> {
        self.unseen_failures().find(|&(_, entry, _)| entry == ix).map(|(member, _, why)| (member, why))
    }

    fn waits(&self, ix: usize, held: Option<usize>) -> bool {
        self.unread.contains(&ix) || held == Some(ix) || self.asks.contains(&ix) || self.plan_waiting(ix) || self.failure(ix).is_some()
    }

    /// Takes what came since the last status: an event if it still waits.
    /// Returns the entry that goes before the text of `base`, the one that
    /// holds the status.
    pub(super) fn leading(&mut self, base: Option<usize>, held: Option<usize>) -> Option<usize> {
        // a message's own text counts the others that wait
        let alone = base.is_some_and(|ix| !self.asks.contains(&ix) && !self.plan_waiting(ix) && self.failure(ix).is_none());
        let base = base.map(|ix| self.entries[ix].serial);
        if !self.news.arrived.is_empty() {
            let mut arrived = std::mem::take(&mut self.news.arrived);
            let (mut told, mut lead) = (false, None);
            for serial in arrived.drain(..) {
                let Some(ix) = self.entry_index(serial).filter(|&ix| self.waits(ix, held)) else { continue };
                told = true;
                let message = matches!(self.entries[ix].kind, Kind::Post { .. });
                // a message is told before an ask or a failure of the same moment
                if !alone && Some(serial) != base && lead.is_none_or(|(_, before)| message || !before) {
                    lead = Some((serial, message));
                }
            }
            self.news.arrived = arrived;
            if told {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
                self.news.event = now.max(self.news.event + 1);
                self.news.fresh = true;
                self.news.lead = lead.map(|(serial, _)| serial).zip(base);
            }
        }
        let (lead, over) = self.news.lead?;
        let ix = self.entry_index(lead).filter(|&ix| base == Some(over) && self.waits(ix, held));
        if ix.is_none() {
            self.news.lead = None;
        }
        ix
    }

    /// The entry that a notification named, while it waits: the one with the
    /// serial `named`, or the one that leads the status text.
    pub(super) fn told_entry(&self, named: Option<u64>) -> Option<usize> {
        let serial = named.or(self.news.lead.map(|(lead, _)| lead))?;
        self.entry_index(serial).filter(|&ix| self.waits(ix, None))
    }

    /// Writes what entry `ix` says as a notification to `out`; `unread` is
    /// the count of the messages that wait.
    pub(super) fn news_line(&self, ix: usize, unread: usize, out: &mut String) {
        use std::fmt::Write as _;
        let e = &self.entries[ix];
        let _ = if self.asks.contains(&ix) {
            write!(out, "@{} asks: {}", e.who, e.text.lines().next().unwrap_or(""))
        } else if self.plan_waiting(ix) {
            // an approval, as a member's ask is, not one more message
            write!(out, "@{}'s plan #{} waits for your approval", e.who, e.post)
        } else if let Some((member, why)) = self.failure(ix) {
            write!(out, "@{}'s turn failed: {why}", self.agents[member].name)
        } else {
            startup::unread_line(e, unread, out);
            Ok(())
        };
    }

    /// What to write to Tern for `status`, none if it has it. Tern only
    /// refreshes the text of a state that stays: idle before it makes a new
    /// event a notification.
    pub(crate) fn tern_status<'a>(&mut self, status: &'a str, reported: &str) -> Option<Cow<'a, str>> {
        const IDLE: &str = "\x1b]7501;state=idle:app=collab\x1b\\";
        let told = |s: &str| s.starts_with("\x1b]7501;state=blocked") || s.starts_with("\x1b]7501;state=error");
        if std::mem::take(&mut self.news.fresh) && told(reported) && told(status) {
            return Some(Cow::Owned([IDLE, status].concat()));
        }
        (status != reported).then_some(Cow::Borrowed(status))
    }

    /// Where the person is now. Back at the open conversation, they read
    /// what came there while they were away: true if that changed the count.
    pub(super) fn seen_at(&mut self, seen: Seen) -> bool {
        let unread = self.unread.len();
        if std::mem::replace(&mut self.news.seen, seen) != seen && seen != Seen::Away && !self.unread.is_empty() {
            let page = seen == Seen::Here;
            if let Some(first) = self.read_on_return(page, Self::read_open) {
                self.news.reveal = Some((page, first));
            }
        }
        self.unread.len() != unread
    }

    /// Notes what `read` reads because the person came back.
    pub(super) fn read_on_return<R>(&mut self, page: bool, read: impl FnOnce(&mut Self) -> R) -> R {
        let (unread, restored) = (self.unread.clone(), self.inbox_history.unread.clone());
        let result = read(self);
        if self.unread.len() < unread.len() {
            let mut now = ReadOnReturn {
                page,
                event: Some(self.news.event),
                unread: unread.into_iter().filter(|ix| !self.unread.contains(ix)).map(|ix| self.entries[ix].serial).collect(),
                restored: restored.difference(&self.inbox_history.unread).copied().collect(),
                frame: Default::default(),
            };
            // They left and came back again with no input since: the screen
            // may not have shown them the first yet.
            if let Some(before) = self.news.returned.take().filter(|read| read.page == page) {
                now.unread.extend(before.unread);
                now.restored.extend(before.restored);
            }
            self.news.returned = Some(now);
        }
        result
    }

    /// The conversation gave way before the person saw what came in it.
    pub(super) fn unread_again(&mut self, read: ReadOnReturn) {
        for serial in read.unread {
            if let Some(ix) = self.entry_index(serial).filter(|ix| !self.unread.contains(ix)) {
                self.unread.push(ix);
            }
        }
        self.inbox_history.unread.extend(read.restored);
    }

    /// The post of the open conversation that the page, or Tern, scrolls to
    /// in the frame it draws now.
    pub(super) fn revealed_post(&mut self, page: bool) -> Option<u64> {
        let (_, serial) = self.news.reveal.take_if(|(at, _)| *at == page)?;
        let (open, ix) = (self.reply_index()?, self.entry_index(serial)?);
        self.thread(open).contains(&ix).then_some(serial)
    }

    /// The messages of the open conversation are read while the person is
    /// there. Returns the first of them, by serial.
    pub(super) fn read_open(&mut self) -> Option<u64> {
        // One opened from a search shows the match and does not follow its end.
        if self.news.seen == Seen::Away || self.unread.is_empty() || self.surface.inbox_search.opened.is_some() {
            return None;
        }
        let open = self.reply_index()?;
        let thread = self.thread(open);
        let came = self.unread.iter().copied().filter(|ix| thread.contains(ix));
        let (first, newest) = (came.clone().min()?, came.max()?);
        self.unread.retain(|ix| !thread.contains(ix));
        // Tern gets it all the same, and notifies if its window is in the background
        if self.news.seen == Seen::Tern {
            self.surface.held = Some(self.entries[open].serial);
            self.news.read_in_tern = Some(self.entries[newest].serial);
        }
        Some(self.entries[first].serial)
    }

    /// For a local desktop project: the last message or failed turn while it
    /// waits, by serial, and whether it is a failed turn.
    pub(super) fn local_news(&self) -> Option<(usize, u64, bool)> {
        let serial = self.news.last?;
        let ix = self.entry_index(serial)?;
        let failed = self.failure(ix).is_some();
        (failed || self.unread.contains(&ix)).then_some((ix, serial, failed))
    }
}
