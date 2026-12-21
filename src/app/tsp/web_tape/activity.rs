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

//! Member turn times for the Web Tape. A stored turn records only its end.

use super::*;
use std::cell::RefCell;

const JOIN: i64 = 60_000;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub(super) from: i64,
    pub(super) to: Option<i64>,
    pub(super) known_start: bool,
}

impl Span {
    fn join(&mut self, next: Self) -> bool {
        if let Some(end) = self.to.filter(|end| next.from - end < JOIN) {
            self.to = next.to.map(|next_end| next_end.max(end));
            true
        } else {
            false
        }
    }
}

fn add(spans: &mut Vec<Span>, span: Span) {
    if !spans.last_mut().is_some_and(|last| last.join(span)) {
        spans.push(span);
    }
}

#[derive(Default)]
struct Archive {
    day: Option<i64>,
    spans: BTreeMap<String, Vec<Span>>,
}

pub(super) struct Activity {
    boot: chrono::DateTime<chrono::Utc>,
    archive: RefCell<Archive>,
    live: BTreeMap<String, Vec<Span>>,
    pub(super) restored_through: Option<u64>,
}

impl Default for Activity {
    fn default() -> Self {
        Self { boot: chrono::Utc::now(), archive: RefCell::default(), live: BTreeMap::new(), restored_through: None }
    }
}

impl Activity {
    pub(super) fn ended(&mut self, who: &str, from: i64, to: i64) {
        let spans = self.live.get_mut(who);
        let spans = match spans {
            Some(spans) => spans,
            None => self.live.entry(who.to_owned()).or_default(),
        };
        let cut = spans.partition_point(|span| span.to.is_some_and(|end| end < to - 25 * HOUR));
        spans.drain(..cut);
        add(spans, Span { from, to: Some(to.max(from)), known_start: true });
    }

    pub(super) fn read(&self, app: &App, day: i64) {
        let mut archive = self.archive.borrow_mut();
        if archive.day == Some(day) {
            return;
        }
        let Some(from) = chrono::DateTime::from_timestamp_millis(day) else { return };
        if from >= self.boot {
            *archive = Archive { day: Some(day), spans: BTreeMap::new() };
            return;
        }
        if let Some(loaded) = app
            .hub
            .try_read(|s| {
                let mut spans = BTreeMap::new();
                s.tape_turn_ends(from, self.boot, |who, end| {
                    if let Some(spans) = spans.get_mut(who) {
                        add(spans, Span { from: end, to: Some(end), known_start: false });
                    } else {
                        spans.insert(who.to_owned(), vec![Span { from: end, to: Some(end), known_start: false }]);
                    }
                })?;
                Ok::<_, stoolap::Error>(spans)
            })
            .and_then(Result::ok)
        {
            *archive = Archive { day: Some(day), spans: loaded };
        }
    }

    pub(super) fn spans(&self, day: i64, who: &str, active: Option<i64>) -> Vec<Span> {
        let archive = self.archive.borrow();
        let old = (archive.day == Some(day)).then(|| archive.spans.get(who)).flatten();
        let live = self.live.get(who);
        let mut spans = old.map_or_else(Vec::new, |spans| spans.to_vec());
        for span in live.into_iter().flatten().filter(|span| span.to.is_some_and(|end| end >= day)) {
            add(&mut spans, *span);
        }
        if let Some(from) = active {
            add(&mut spans, Span { from, to: None, known_start: true });
        }
        spans
    }
}
