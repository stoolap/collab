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

//! A task's clock and its spend, in parts: one for each owner's hold of the
//! task.

use super::*;

/// A held task past this many times the median cost of a finished one is
/// over its budget, once BUDGET_KNOWN tasks have a cost.
pub(super) const BUDGET: f64 = 3.0;
pub(super) const BUDGET_KNOWN: usize = 5;

/// A task's clock and its spend: each owner's from its own claim, so a
/// task given back and taken by another costs the two parts, not the
/// difference of two members' totals.
#[derive(Default)]
pub(super) struct Claim {
    /// Its first claim; none when that is not known.
    pub(super) at: Option<Instant>,
    /// Who holds it now, from its claim; none once given back.
    pub(super) owner: Option<Part>,
    /// What the owners before spent on it, in the parts ended (App::given
    /// has those not yet).
    pub(super) earlier: f64,
    /// How those parts were paid; none before the first ends.
    pub(super) paid: Option<Paid>,
    /// The turn ends between which the owners before worked on it, in
    /// those parts: their tokens, as `earlier` is their dollars.
    pub(super) spans: Vec<Worked>,
    /// A part of an owner before has no price: the task's cost is not
    /// known.
    pub(super) unknown: bool,
}

/// A member and two of its turn ends: what it used between them went to
/// a task.
pub(super) type Worked = (String, store::At, store::At);

/// A done waiting on a part given back (App::due).
pub(super) type Due = (i64, usize, i64, Option<Priced>, Vec<Worked>);

/// A part's dollars and how they were paid.
pub(super) type Priced = (f64, Paid);

/// An owner's hold of a task, from its claim. A member's turn goes to one
/// task: the one it works on, which it claimed or had sent back last of
/// those it holds not in review; the others wait.
pub(super) struct Part {
    pub(super) who: String,
    /// What it had spent in all at its claim, less what it spent while the
    /// part waited.
    since: f64,
    /// How it paid then, and how many times its way to pay had changed
    /// (App::paid_now): a change since makes the part Mixed.
    pub(super) paid: (Paid, u32),
    /// What its member had spent in all when the part began to wait; none
    /// while its member works on it.
    pub(super) waits: Option<f64>,
    /// Done and in review: it waits until sent back.
    pub(super) done: bool,
    /// When it last became its member's work, of App::works: the last one
    /// held not in review is.
    pub(super) order: u64,
    /// The turn ends between which its member worked on it, the last open
    /// while it does: its tokens.
    spans: Vec<(store::At, Option<store::At>)>,
}

impl Part {
    /// A part from a claim at `spent`, waiting until App::work_on.
    pub(super) fn new(who: &str, spent: f64, paid: (Paid, u32), order: u64) -> Self {
        Part { who: who.to_owned(), since: spent, paid, waits: Some(spent), done: false, order, spans: Vec::new() }
    }

    /// How it was paid, with its member paying as `now` (App::paid_now).
    pub(super) fn paid(&self, now: (Paid, u32)) -> Paid {
        paid_as(self.paid, now)
    }

    /// What its member spent on it, with its member's spend in all at
    /// `spent`.
    pub(super) fn spent(&self, spent: f64) -> f64 {
        self.waits.unwrap_or(spent) - self.since
    }

    /// It waits from the turn end at `spent`, `at`.
    pub(super) fn wait(&mut self, (spent, at): store::TurnEnd) {
        if self.waits.is_none() {
            self.waits = Some(spent);
            if let Some(span) = self.spans.last_mut() {
                span.1 = Some(at);
            }
        }
    }

    /// Its member works on it from the turn end at `spent`, `at`.
    pub(super) fn go_on(&mut self, (spent, at): store::TurnEnd) {
        if let Some(waited) = self.waits.take() {
            self.since += spent - waited;
            self.spans.push((at, None));
        }
    }

    /// Its spans, the one open to `to`.
    pub(super) fn spans_to(&self, to: store::At) -> impl Iterator<Item = Worked> + '_ {
        self.spans.iter().map(move |&(from, upto)| (self.who.clone(), from, upto.unwrap_or(to)))
    }
}

/// How a part was paid that began paying as `was`, its member paying as
/// `now` (App::paid_now): a change between makes it Mixed.
pub(super) fn paid_as(was: (Paid, u32), now: (Paid, u32)) -> Paid {
    if was.1 == now.1 { was.0 } else { was.0.and(now.0).and(Paid::Mixed) }
}

/// What a member spent on a part, its spend in all at `spent`: none on a
/// plan with no dollars for it, as a $0 would pull the budget's median
/// down.
pub(super) fn part(p: &Part, spent: f64, on_plan: bool) -> Option<f64> {
    let part = p.spent(spent).max(0.0);
    (!on_plan || part >= 0.005).then_some(part)
}
