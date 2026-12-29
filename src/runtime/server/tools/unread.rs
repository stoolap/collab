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

//! What a member has not read yet: the news a reply carries, the news that
//! holds back a write, and how far the member has read.

use super::*;

impl Conn {
    /// Hold a write only when there is news to show. A recalled message can
    /// still be in the hub's index. Read the store before retrying past it.
    pub(in crate::runtime::server) fn write_or_show_news(
        &self,
        mut seen: i64,
        cancelled: impl Fn() -> bool,
        out: &mut String,
        read: &mut Option<hub::ReadMark>,
        mut write: impl FnMut(i64) -> Result<Option<i64>, String>,
    ) -> Result<Option<i64>, String> {
        loop {
            if cancelled() {
                return Err("Stopped before writing.".into());
            }
            if let Some(id) = write(seen)? {
                return Ok(Some(id));
            }
            let Some((through, mark)) = self
                .hub
                .news_before_write(self.slot, &cancelled, |s, autos, members| {
                    let last = news(s, &self.name, autos, members, seen, out)?;
                    Ok((!out.is_empty()).then_some(last))
                })
                .map_err(|e| format!("database error: {e}"))?
            else {
                return Err("Stopped before writing.".into());
            };
            if let Some(mark) = mark {
                *read = Some(mark);
                return Ok(None);
            }
            // The read held the hub lock. Check any later message on retry.
            seen = through;
        }
    }

    /// Writes what is new for this member to `out`, its read in `read`.
    pub(in crate::runtime::server) fn digest(&self, out: &mut String, read: &mut Option<hub::ReadMark>) -> stoolap::Result<()> {
        let mut news = String::new();
        self.news(&mut news, read)?;
        let changes = digest(&self.hub, &self.name, self.slot, self.codex, &news, out)?;
        // with no message in it too: a reply not written gives the board
        // and the changes back
        let mark = read.take().unwrap_or_else(|| self.hub.mark_own_read(self.slot, i64::MIN));
        *read = Some(mark.carrying(changes));
        Ok(())
    }

    /// Appends the others' messages since this member's last read. `read`
    /// gets their read mark: they are read once the reply is written. When
    /// they are too many to read whole, it is a catch-up.
    pub(super) fn news(&self, out: &mut String, read: &mut Option<hub::ReadMark>) -> stoolap::Result<()> {
        let since = self.seen();
        let last = news(&self.session, &self.name, self.hub.autos_for(&self.name).as_deref(), &self.hub.members(), since, out)?;
        if last > since {
            *read = Some(self.hub.mark_own_read(self.slot, last));
        }
        Ok(())
    }

    /// The last message this member has read: its own reads, and what its
    /// wakes its program wrote read for it (`read_for`).
    pub(in crate::runtime::server) fn seen(&self) -> i64 {
        let woke = self.hub.kept_at(self.slot);
        self.seen.fetch_max(woke, Ordering::AcqRel).max(woke)
    }
}
