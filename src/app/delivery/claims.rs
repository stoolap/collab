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

//! Who works on which task and since when: the parts that claims, dones
//! and give-backs open and close, live and as a start reads them back.

use super::*;

impl App {
    /// A claim notice starts a task's clock; a done notice gets the size of
    /// its change, how long since and what its owner spent ("· +184 −41 ·
    /// 14m · $1.20").
    pub(super) fn receipt(&mut self, ix: usize, p: &Posted) {
        use std::fmt::Write as _;
        if p.kind == "review" {
            if p.about.step.as_deref() == Some("review.back")
                && let (Some(owner), Some(id)) = (p.about.whom.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        // a rebase's failed check gives the task back to its owner, as no
        // review sends it back; one that changed nothing (check.fail) is not
        if p.kind == "check" {
            if p.about.step.as_deref() == Some("check.back")
                && let (Some(owner), Some(id)) = (p.about.actor.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        let drop_owner = matches!(p.about.step.as_deref(), Some("drop.drop" | "drop.reopen")).then_some(p.about.whom.as_deref()).flatten();
        let Some(who) = drop_owner.or_else(|| actor(p)) else { return };
        let verb = match p.kind.as_str() {
            "claim" | "assign" => "claimed task ",
            "done" => "finished task ",
            "drop" => "",
            _ => return,
        };
        // "@who finished task 7 at 1a2b3c4 …": read in a notice from before collab kept its task and sha
        let rest = p.body.get(1 + who.len()..).and_then(|r| r.strip_prefix(' ')).and_then(|r| r.strip_prefix(verb));
        let id = rest.and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<i64>().ok());
        let Some(id) = p.about.task.or(id) else { return };
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan, removed) = (a.cost(), a.harness.features().plan_price.is_some(), a.removed);
        let idle = !matches!(a.status, Status::Working | Status::Asking);
        if p.kind == "drop" {
            // given back: its owner's part ends with its turn, when its
            // spend is known
            if let Some(part) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.take_if(|o| o.who == who)) {
                self.delivery.given.push((id, part));
                // one removed left no turn end: its part is not known
                if idle {
                    self.end_parts(who, (!removed).then_some(spent), on_plan);
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                } else if !self.delivery.leaving.iter().any(|w| w == who) {
                    // its turn is the task's: what it works on next
                    // starts at its end
                    self.delivery.leaving.push(who.to_owned());
                }
            }
            return;
        }
        #[cfg(test)]
        let receipt_at = self.delivery.receipt_at;
        let now = || {
            #[cfg(test)]
            if let Some(at) = receipt_at {
                return at;
            }
            Instant::now()
        };
        if matches!(p.kind.as_str(), "claim" | "assign") {
            // a task sent back and claimed again keeps its first clock;
            // a new owner's spend counts from its own claim
            let paid = self.paid_now(who);
            self.delivery.works += 1;
            let order = self.delivery.works;
            let c = self.delivery.claims.entry(id).or_insert_with(|| Claim { at: Some(now()), ..Claim::default() });
            match c.owner.as_mut() {
                Some(o) if o.who == who => (o.order, o.done) = (order, false),
                _ => {
                    if let Some(before) = c.owner.replace(Part::new(who, spent, paid, order)) {
                        // a give-back not seen: its part ends with its turn
                        self.delivery.given.push((id, before));
                    }
                }
            }
            // a turn with a done or a give-back is theirs; one an /assign
            // came in is the task's it had, and the one assigned is next
            let busy = p.about.step.as_deref() == Some("assign.busy");
            // its turn may have ended before this notice: the one assigned
            // goes on from that end, as a start reads it
            let ended = busy
                .then(|| self.delivery.assigned.iter().position(|a| a.0 == who && a.1 == id))
                .flatten()
                .and_then(|k| self.delivery.assigned.swap_remove(k).2);
            if !self.delivery.leaving.iter().any(|w| w == who) {
                if let Some(end) = ended {
                    self.work_on(who, end);
                } else if busy {
                    self.delivery.leaving.push(who.to_owned());
                } else {
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                }
            }
            return;
        }
        // the turn it is done in is the task's, and what it works on next
        // starts at that turn's end
        if !self.delivery.leaving.iter().any(|w| w == who) {
            if let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
                self.delivery.works += 1;
                o.order = self.delivery.works;
            }
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
            self.delivery.leaving.push(who.to_owned());
        }
        // in review: it waits from that turn's end, unless sent back
        if let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            o.done = true;
        }
        let mut line = String::new();
        // the change from where it parts from the checkout
        let at = || rest?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(" at ")?.split([' ', ';']).next().filter(|s| !s.is_empty());
        if let Some(sha) = p.about.sha.as_deref().or_else(at)
            && let Some(size) = self
                .hub
                .read(|s| s.pr_delivery(id))
                .ok()
                .flatten()
                .filter(|t| t.head == sha)
                .map(|t| t.stat)
                .or_else(|| {
                    let base = crate::runtime::server::stack::range_base(&self.paths.root, "HEAD", sha, self.hub.main_flow);
                    crate::runtime::server::git(&self.paths.root, &["diff", "--shortstat", &format!("{base}...{sha}")])
                })
                .and_then(|s| shortstat(&s))
        {
            let _ = write!(line, " · {size}");
        }
        if let Some(at) = self.delivery.claims.get(&id).and_then(|c| c.at) {
            let _ = write!(line, " · {}", elapsed(now().saturating_duration_since(at)));
        }
        if let Some(line) = line.strip_prefix(' ') {
            let _ = write!(self.entries[ix].text, "\n{line}");
        }
        // what it cost and used: Claude Code and Codex count a turn's only
        // at its end, so a done in a turn is costed when that turn ends; a
        // start rebuilds what the claims before it cost
        self.delivery.unpriced.push((who.to_owned(), id, ix, p.id));
        if idle {
            self.costed(who);
        }
    }

    /// The tasks held now, their clocks and their owners' parts as the
    /// claims, give-backs and kept parts before this start left them: a
    /// receipt keeps them live only in memory. A give-back with no part
    /// kept ended in the run before or never had a price: its task's cost
    /// is not known.
    pub(in crate::app) fn reclaim(&mut self) {
        let (held, parts) = match self.hub.read(|s| s.held_claims()) {
            Ok(held) => held,
            Err(e) => return crate::log!("collab: the claims before this start: {e}"),
        };
        let now = (Instant::now(), chrono::Utc::now());
        // each task's give-backs less its parts kept
        let mut open: HashMap<i64, i64> = HashMap::new();
        // as receipt does: a member whose turn had a done or a give-back
        // works on what is next from that turn's end, if one was kept
        let mut leaving: HashMap<String, Option<store::TurnEnd>> = HashMap::new();
        for h in held {
            // a member with no turn before had spent nothing
            let before = h.before.unwrap_or((0.0, h.at.unwrap_or(now.1)));
            if let Some(end) = leaving.get(&h.who).copied()
                && end.is_none_or(|e| e.1 <= before.1)
            {
                leaving.remove(&h.who);
                self.work_on(&h.who, end.unwrap_or(before));
            }
            let leaves = leaving.contains_key(&h.who);
            self.delivery.works += 1;
            let order = self.delivery.works;
            let c = self
                .delivery
                .claims
                .entry(h.task)
                .or_insert_with(|| Claim { at: h.at.and_then(|at| now.0.checked_sub((now.1 - at).to_std().ok()?)), ..Claim::default() });
            let mine = c.owner.as_mut().filter(|o| o.who == h.who);
            // a part given back ends with its turn: its tokens with it
            let mut gave = None;
            match h.kind {
                HeldKind::Claim | HeldKind::Busy => match mine {
                    Some(o) => (o.order, o.done) = (order, false),
                    // how it paid then is not kept; a give-back
                    // not seen ends at this claim
                    None => gave = c.owner.replace(Part::new(&h.who, before.0, (Paid::Unknown, 0), order)).zip(h.at),
                },
                HeldKind::Back => {
                    if let Some(o) = mine {
                        (o.order, o.done) = (order, false);
                    }
                }
                HeldKind::Done => {
                    if let Some(o) = mine
                        && !leaves
                    {
                        o.order = order;
                    }
                }
                // a turn not ended before this start: its part has no price
                HeldKind::Drop => gave = c.owner.take_if(|o| o.who == h.who).map(|p| (p, h.after.map_or(now.1, |e| e.1))),
            }
            if let Some((part, end)) = gave {
                c.spans.extend(part.spans_to(end));
                *open.entry(h.task).or_default() += 1;
            }
            // a give-back's turn goes on as it was until its end
            if !leaves && !matches!(h.kind, HeldKind::Drop | HeldKind::Busy) {
                self.work_on(&h.who, before);
            }
            if h.kind == HeldKind::Done
                && let Some(o) = self.delivery.claims.get_mut(&h.task).and_then(|c| c.owner.as_mut()).filter(|o| o.who == h.who)
            {
                o.done = true;
            }
            // an /assign in a turn: that turn stays with the task it had
            if matches!(h.kind, HeldKind::Done | HeldKind::Drop | HeldKind::Busy) && !leaves {
                leaving.insert(h.who, h.after);
            }
        }
        for (who, end) in leaving {
            match end {
                Some(end) => self.work_on(&who, end),
                // its turn ends in this run
                None => self.delivery.leaving.push(who),
            }
        }
        for (task, value, paid) in parts {
            if let Some(c) = self.delivery.claims.get_mut(&task) {
                c.earlier += value;
                c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                *open.entry(task).or_default() -= 1;
            }
        }
        for (task, n) in open {
            if let Some(c) = self.delivery.claims.get_mut(&task) {
                c.unknown = n > 0;
            }
        }
    }

    /// Member `who`'s last turn end in this run, at its spend in all
    /// `spent`: now, when none.
    pub(super) fn turn_end(&self, who: &str, spent: f64) -> store::TurnEnd {
        (spent, self.delivery.ended.get(who).copied().unwrap_or_else(chrono::Utc::now))
    }

    /// Member `who` works on the part it holds not in review that it
    /// claimed or had sent back last, from the turn end `end`; its other
    /// parts wait from there.
    pub(super) fn work_on(&mut self, who: &str, end: store::TurnEnd) {
        let mine = || self.delivery.claims.values().filter_map(|c| c.owner.as_ref()).filter(|o| o.who == who);
        let work = mine().filter(|o| !o.done).map(|o| o.order).max();
        for o in self.delivery.claims.values_mut().filter_map(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            if Some(o.order) == work { o.go_on(end) } else { o.wait(end) }
        }
    }

    /// Task `id` sent back to its owner `who`: it works on it again, from
    /// its last turn end or, in a turn with a done or a give-back, from
    /// that turn's end.
    fn sent_back(&mut self, who: &str, id: i64) {
        let Some(o) = self.delivery.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) else { return };
        self.delivery.works += 1;
        (o.order, o.done) = (self.delivery.works, false);
        if !self.delivery.leaving.iter().any(|w| w == who)
            && let Some(spent) = spent_by(&self.agents, who)
        {
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
        }
    }
}
