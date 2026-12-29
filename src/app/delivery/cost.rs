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

//! What turns and tasks cost: a turn's spend and tokens as it ends, a
//! task's price from its parts, and the task budget.

use super::*;

impl App {
    /// Member `who`'s turn ended at `spent` (none: it left or has no
    /// price): the parts it gave back end, each kept with its task as a
    /// COST_PART, and a done that waited for the last of its task's goes
    /// out.
    pub(in crate::app) fn end_parts(&mut self, who: &str, spent: Option<f64>, on_plan: bool) {
        // the common case: none given back
        if !self.delivery.given.iter().any(|g| g.1.who == who) {
            return;
        }
        let now = self.paid_now(who);
        // the turn end it ends at: its tokens to there
        let at = self.turn_end(who, 0.0).1;
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.delivery.given).into_iter().partition(|g| g.1.who == who);
        self.delivery.given = rest;
        for (id, given) in mine {
            let c = self.delivery.claims.entry(id).or_default();
            // its dollars are the turns' spend: a retention cut takes only
            // its tokens, which priced() reads from its spans
            match spent.and_then(|spent| part(&given, spent, on_plan)) {
                Some(part) => {
                    let paid = given.paid(now);
                    c.earlier += part;
                    c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                    c.spans.extend(given.spans_to(at));
                    let _ = self.hub.add_cost_part(id, part, paid);
                }
                None => c.unknown = true,
            }
            if !self.delivery.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
    }

    /// How member `who` pays now, and how many times that
    /// changed since collab started: a part that sees a change is Mixed.
    /// An OpenAI member by the key or the plan collab uses; a Claude
    /// member by its init's `apiKeySource` and its login, not
    /// known before them.
    pub(in crate::app) fn paid_now(&mut self, who: &str) -> (Paid, u32) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return (Paid::Unknown, 0) };
        let now = match a.harness.features().billing {
            harness::Billing::Collab if self.uses_api(a) => Paid::Api,
            harness::Billing::Collab => Paid::Plan,
            harness::Billing::Login => spend::claude_paid(a),
            harness::Billing::Unknown | harness::Billing::Quota => Paid::Unknown,
        };
        match self.delivery.paying.get_mut(who) {
            Some(seen) => {
                if seen.0 != now {
                    *seen = (now, seen.1 + 1);
                }
                *seen
            }
            None => *self.delivery.paying.entry(who.to_owned()).or_insert((now, 0)),
        }
    }

    /// Task `id`'s parts given back all ended: its dones that waited get
    /// their cost, or none when a part has no price.
    fn priced(&mut self, id: i64) {
        use std::fmt::Write as _;
        if !self.delivery.due.iter().any(|w| w.0 == id) {
            return;
        }
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.delivery.due).into_iter().partition(|w| w.0 == id);
        self.delivery.due = rest;
        let Some(c) = self.delivery.claims.get(&id).filter(|c| !c.unknown) else { return };
        for (_, ix, post, own, spans) in mine {
            // its tokens in the turns its owners worked on it, as its
            // dollars: an OpenAI member's requests and the turns of Claude
            // Code and Codex, as one sum when one moved between them; none
            // when a retention cut took requests a span reads
            let mut unpriced = false;
            let sum = self.hub.read(|s| {
                let mut sum = [0; 4];
                for (who, from, to) in c.spans.iter().chain(&spans) {
                    unpriced |= s.unpriced_between(who, *from, *to)?;
                }
                for (who, from, to) in c.spans.iter().chain(&spans) {
                    if !s.request_span_known(who, *from) {
                        return Ok(None);
                    }
                    let (openai, turns) = (s.requests_between(who, *from, *to)?, s.turns_between(who, *from, *to)?);
                    for k in 0..4 {
                        sum[k] += openai[k] + turns[k];
                    }
                }
                stoolap::Result::Ok(Some(sum))
            });
            let Ok(sum) = sum else { continue };
            if let Some(sum) = sum {
                let _ = used(&self.hub, id, sum);
            }
            // a turn at another API address: the dollars known are not the task's cost
            if unpriced {
                if let Some(e) = self.entries.get_mut(ix).filter(|e| e.post == post) {
                    let _ = write!(e.text, " · {}", spend::PRICE_UNKNOWN);
                    if sum.is_none() {
                        e.text.push_str(" · tokens unknown");
                    }
                }
                continue;
            }
            let Some((own, paid)) = own else { continue };
            let (cost, paid) = (c.earlier + own, c.paid.map_or(paid, |p| p.and(paid)));
            // kept with the task too, to weigh a change to what members
            // spend, with how it was paid: a budget weighs a member's
            // spend by the tasks paid as it pays
            let _ = self.hub.add_metric(id, SYSTEM, "cost", cost, Some("$"), None, paid.note());
            // its card, unless dropped from the stream since; one paid
            // both ways in the words Spend uses
            if let Some(e) = self.entries.get_mut(ix).filter(|e| e.post == post) {
                let _ = write!(e.text, " · ${cost:.2}");
                if paid == Paid::Mixed {
                    e.text.push_str(" · plan + API");
                }
                if sum.is_none() {
                    e.text.push_str(" · tokens unknown");
                }
            }
        }
    }

    /// What task `id` has cost while member `who` holds it: the parts
    /// ended, the ones given back still running and its own; none when
    /// another holds it or a part is not known. With how its parts were
    /// paid as one.
    fn task_cost(&mut self, id: i64, who: &str) -> Option<Priced> {
        let mut gave = Vec::new();
        for (_, given) in self.delivery.given.iter().filter(|g| g.0 == id) {
            gave.push((given.who.clone(), given.spent(spent_by(&self.agents, &given.who)?), given.paid));
        }
        let now = self.paid_now(who);
        let c = self.delivery.claims.get(&id).filter(|c| !c.unknown)?;
        let owner = c.owner.as_ref().filter(|o| o.who == who)?;
        let mut cost = c.earlier + owner.spent(spent_by(&self.agents, who)?);
        let mut paid = c.paid.map_or(owner.paid(now), |p| p.and(owner.paid(now)));
        for (giver, spent, was) in gave {
            cost += spent;
            paid = paid.and(paid_as(was, self.paid_now(&giver)));
        }
        Some((cost, paid))
    }

    /// A plan's member `i`: what openai_requests holds of its session, its
    /// card's tokens.
    pub(in crate::app) fn tokens(&mut self, i: usize) {
        let a = &self.agents[i];
        if a.harness.features().plan_price.is_none() {
            return;
        }
        let Some(session) = a.session.clone() else { return };
        let after = counted_to(a, &session);
        if let Ok((new, last)) = self.hub.write(|s| stoolap::Result::Ok((s.request_usage(&session, after)?, s.last_in(&session)?))) {
            let a = &mut self.agents[i];
            add_requests(a, &session, new);
            (a.last_compact, a.last, a.last_at) = (last.compact, last.tokens, last.at);
            if a.harness.features().records_requests {
                kept_prompt(a, &self.hub, &session);
            }
        }
    }

    /// Whether Claude member `i`'s turn that ends paid the API:
    /// only when it paid so as it started and now, with no change
    /// in it; none for another member. Read before its end can start its
    /// next turn.
    pub(in crate::app) fn turn_paid_api(&mut self, i: usize) -> Option<bool> {
        let a = &mut self.agents[i];
        if a.harness.features().billing != harness::Billing::Login {
            return None;
        }
        Some(a.paid_from.take() == Some(Paid::Api) && a.paid() == Paid::Api)
    }

    /// Keeps member `i`'s turn as it ended, so a restart carries on from
    /// it: its spend, its context and what its requests used.
    /// Keeps member i's turn, and adds its spend to today's on the Spend
    /// sheet: the days are read in all only as collab starts.
    /// `api`: whether a Claude member's turn paid the API (turn_paid_api).
    pub(in crate::app) fn keep_turn(&mut self, i: usize, api: Option<bool>, reported: f64) {
        let a = &mut self.agents[i];
        let (spent, base, context, used) = (a.cost(), a.base(), a.context, std::mem::take(&mut a.used));
        let subagent = a.subagent_used.take();
        // an others member's endpoint as its turn started
        let provider = a.provider();
        let (name, keep_tokens) = (&a.name, a.harness.features().turn_tokens);
        let paid_api = api == Some(true);
        match self.hub.write(|s| s.add_turn_with_subagent(name, spent, base, context, used, api, provider, a.reported_usd, keep_tokens, subagent)) {
            Ok((turn, api, at)) => {
                let today = at.with_timezone(&chrono::Local).date_naive();
                self.spend.activity.record(today);
                self.spend.unmerged_usd += reported;
                if paid_api {
                    self.close_screen.claude_api += turn;
                }
                if let Some(api) = api {
                    self.agents[i].api_spent = api;
                }
                // its kept turns' sum, as its session's start read it
                if self.agents[i].sums_turns() {
                    for (sum, n) in self.agents[i].tokens.iter_mut().zip(used) {
                        *sum += n;
                    }
                }
                let name = &self.agents[i].name;
                // after the turn's own time: a task's tokens are the turns
                // after one of its member's turn ends
                let now = chrono::Utc::now();
                self.delivery.ended.insert(name.clone(), now);
                // the turn an /assign came in ended before its notice
                for a in self.delivery.assigned.iter_mut().filter(|a| a.0 == *name && a.2.is_none()) {
                    a.2 = Some((spent, now));
                }
                // a new day: the window moves on in memory, the days
                // skipped at $0
                if self.days.last().is_none_or(|&(day, _)| day != today) {
                    let old = std::mem::take(&mut self.days);
                    self.days = (0..DAYS)
                        .rev()
                        .map(|back| today - chrono::Days::new(back as u64))
                        .map(|day| (day, old.iter().find(|&&(d, _)| d == day).map_or(0.0, |&(_, v)| v)))
                        .collect();
                }
                if let Some((_, d)) = self.days.last_mut() {
                    *d += turn;
                }
            }
            Err(e) => crate::log!("collab: @{name}'s turn: {e}"),
        }
    }

    /// Member `who`'s turn ended (or it had none): each done of its that
    /// waits on its spend gets it, on the receipt and as the task's cost.
    pub(in crate::app) fn costed(&mut self, who: &str) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan) = (a.cost(), a.harness.features().plan_price.is_some());
        // how it pays, at each turn end: a part over a change is Mixed
        let now = self.paid_now(who);
        // a part it gave back ends with this turn
        self.end_parts(who, Some(spent), on_plan);
        let (mine, rest) = std::mem::take(&mut self.delivery.unpriced).into_iter().partition(|u| u.0 == who);
        self.delivery.unpriced = rest;
        // now, read once and only when used, as most turn ends have no
        // done: a process that ended keeps no turn end
        let mut now_at = None;
        let mut at = || *now_at.get_or_insert_with(chrono::Utc::now);
        for (_, id, ix, post) in mine {
            // its own part, fixed now: what the owners before gave back
            // may end later; a claim before collab started has none known.
            // What one moved to a plan spent on the task before the move
            // is its part still.
            let Some(owner) = self.delivery.claims.get(&id).and_then(|c| c.owner.as_ref()).filter(|o| o.who == who) else { continue };
            // its turns on it so far: its tokens, kept with its dollars
            // once the parts given back end
            let spans = owner.spans_to(at()).collect();
            let own = part(owner, spent, on_plan).map(|own| (own, owner.paid(now)));
            self.delivery.due.push((id, ix, post, own, spans));
            if !self.delivery.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
        // a turn with a done or a give-back was its task's: what it works
        // on next starts at its end
        if let Some(k) = self.delivery.leaving.iter().position(|w| w == who) {
            self.delivery.leaving.swap_remove(k);
            self.work_on(who, (spent, at()));
        }
    }

    /// The task budget (omp's goal budget): a task member `i` holds whose
    /// spend since its claim passes BUDGET times the median cost of the
    /// finished tasks (once BUDGET_KNOWN of them have one) has its owner
    /// told, once, to wrap it up.
    pub(in crate::app) fn over_budget(&mut self, i: usize) {
        // weighed by the tasks paid as it pays now: a plan's estimates and
        // a key's dollars are not one scale; a mixed task, one from before
        // collab kept how it was paid and a member's own `cost` metric are
        // in no median
        if self.agents[i].price_unknown() {
            // dollars from before its address changed weigh it no more
            self.agents[i].over.clear();
            return;
        }
        let name = self.agents[i].name.clone();
        let paid = match self.paid_now(&name).0 {
            paid @ (Paid::Api | Paid::Plan) => paid,
            Paid::Mixed | Paid::Unknown => return,
        };
        let mut costs: Vec<f64> = self
            .hub
            .measured(|all| all.iter().filter(|m| m.name == "cost").filter_map(|m| m.paid.filter(|p| p.0 == paid).map(|p| p.1)).collect())
            .unwrap_or_default();
        if costs.len() < BUDGET_KNOWN {
            return;
        }
        let half = costs.len() / 2;
        let line = BUDGET * *costs.select_nth_unstable_by(half, f64::total_cmp).1;
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let me = format!("@{name}");
        // its own claim, not one in review
        let held: Vec<i64> = board.lines().filter_map(board_item).filter(|(_, state, _)| *state == me).filter_map(|(id, ..)| id.parse::<i64>().ok()).collect();
        // a task with a part paid another way is on no one scale
        let over: Vec<(i64, f64)> =
            held.into_iter().filter_map(|id| Some((id, self.task_cost(id, &name).filter(|c| c.1 == paid)?.0))).filter(|&(_, cost)| cost > line).collect();
        for &(id, cost) in &over {
            if self.agents[i].over.iter().any(|&(t, _)| t == id) {
                continue;
            }
            let body = format!(
                "@{name}: task {id} has cost ${cost:.2}, more than {BUDGET} times a finished task's median (${:.2}). Start nothing new on it: \
                 commit what works and done it, split what is left into tasks, or drop it with reopen and a handoff note",
                line / BUDGET
            );
            let _ = self.hub.notice_to("budget", &body, Some(&name), About::of(&name, Some(id), None));
        }
        self.agents[i].over = over;
    }
}
