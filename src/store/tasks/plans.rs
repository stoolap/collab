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

//! The plans from plan mode: the step each is at, who reviews it, and
//! whether its author still waits for the approval.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlanStep {
    Review,
    User,
    Member,
    Back,
    Approved,
    Replaced(i64),
    Cancelled,
    Unknown,
}

pub(crate) struct PlanState {
    pub author: String,
    pub step: PlanStep,
    pub raw: String,
    pub reviewer: Option<String>,
}

impl PlanStep {
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "plan.review" => Self::Review,
            "plan.user" => Self::User,
            PLAN_MEMBER => Self::Member,
            "plan.back" => Self::Back,
            "plan.approved" => Self::Approved,
            "plan.cancelled" => Self::Cancelled,
            _ => s.strip_prefix("plan.replaced:").and_then(|id| id.parse().ok()).map_or(Self::Unknown, Self::Replaced),
        }
    }

    pub(crate) fn active(self) -> bool {
        matches!(self, Self::Review | Self::User | Self::Member | Self::Back)
    }

    pub(crate) fn can_cancel(self) -> bool {
        matches!(self, Self::Review | Self::User | Self::Back)
    }

    pub(crate) fn closed_message(self) -> Option<String> {
        match self {
            Self::Replaced(id) => Some(format!("Replaced by plan #{id}.")),
            Self::Cancelled => Some("Plan cancelled. No work will start.".into()),
            _ => None,
        }
    }
}

impl Session {
    /// Plan `id` from plan mode: its author, step (plan.review, plan.user,
    /// plan.back, plan.approved) and reviewer. None for any other message.
    /// An open plan its author's later plan follows reads as replaced by
    /// it: a plan from before a new plan closed the old one waits no more.
    pub fn plan(&self, id: i64) -> Result<Option<(String, String, Option<String>)>> {
        let Some((author, mut step, whom)) = self.stored_plan(id)? else { return Ok(None) };
        if PlanStep::parse(&step).active()
            && let Some(next) = self.plan_next.query_opt::<Option<i64>, _>((id, author.as_str()))?.flatten()
        {
            step = format!("plan.replaced:{next}");
        }
        Ok(Some((author, step, whom)))
    }

    /// Plan `id` as its row holds it: author, step and reviewer.
    fn stored_plan(&self, id: i64) -> Result<Option<(String, String, Option<String>)>> {
        let mut rows = self.plan_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned))))
    }

    /// The step plan `id`'s row holds.
    #[cfg(test)]
    pub fn stored_plan_step(&self, id: i64) -> Result<Option<String>> {
        Ok(self.stored_plan(id)?.map(|(_, step, _)| step))
    }

    pub(crate) fn plan_step(&self, id: i64) -> Result<Option<PlanStep>> {
        Ok(self.plan(id)?.map(|(_, raw, _)| PlanStep::parse(&raw)))
    }

    pub(crate) fn parsed_plan(&self, id: i64) -> Result<Option<PlanState>> {
        Ok(self.plan(id)?.map(|(author, raw, reviewer)| PlanState { author, step: PlanStep::parse(&raw), raw, reviewer }))
    }

    pub fn transition_plan(&self, id: i64, from: &str, to: &str) -> Result<bool> {
        Ok(self.plan_set.execute((id, to, from))? == 1)
    }

    /// Sets the step plan `id`'s row holds, whatever it was.
    #[cfg(test)]
    pub fn set_plan(&self, id: i64, step: &str) -> Result<()> {
        if let Some(from) = self.stored_plan_step(id)? {
            assert!(self.transition_plan(id, &from, step)?, "plan #{id} stays {from}");
        }
        Ok(())
    }

    pub(crate) fn replaced_plans(&self, id: i64) -> Result<Vec<i64>> {
        self.db.query("SELECT id FROM messages WHERE step = $1", (format!("plan.replaced:{id}"),))?.map(|r| r?.get(0)).collect()
    }

    /// Whether `author` waits in plan mode: its last plan from plan mode is
    /// not approved yet.
    pub fn planning(&self, author: &str) -> Result<bool> {
        Ok(self.plan_last.query_opt::<String, _>((author,))?.is_some_and(|s| PlanStep::parse(&s).active()))
    }
}
