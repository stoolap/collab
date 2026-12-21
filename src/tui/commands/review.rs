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

//! The person's review command and the target its draft shows.

use super::*;

const USAGE: &str = "Use /review 3 ok [note] or /review 3 back what to fix. Use task:3 to select a task over a plan.";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    id: i64,
    task_only: bool,
}

#[derive(PartialEq, Eq)]
enum Target {
    Plan(String),
    ClosedPlan(String),
    Task(Option<String>),
}

pub(super) struct Selection {
    key: Key,
    target: Option<Target>,
    changed: bool,
}

pub(in crate::tui) struct ReviewDraft<'a> {
    key: Key,
    pub(in crate::tui) approve: bool,
    note: &'a str,
}

impl<'a> ReviewDraft<'a> {
    pub(in crate::tui) fn parse(text: &'a str) -> Option<Self> {
        let (number, rest) = text.trim_start().strip_prefix("/review ")?.trim_start().split_once(' ')?;
        let task_only = number.starts_with("task:");
        let id = number.strip_prefix("task:").unwrap_or(number).trim_start_matches('#').parse::<i64>().ok().filter(|&id| id > 0)?;
        let rest = rest.trim_start();
        let (verdict, note) = rest.split_once(' ').unwrap_or((rest, ""));
        let approve = match verdict {
            "ok" => true,
            "back" => false,
            _ => return None,
        };
        Some(Self { key: Key { id, task_only }, approve, note: note.trim() })
    }

    pub(in crate::tui) fn id(&self) -> i64 {
        self.key.id
    }

    pub(in crate::tui) fn same_verdict(&self, other: &Self) -> bool {
        self.key == other.key && self.approve == other.approve
    }
}

impl App {
    fn resolve_review(&self, key: Key) -> stoolap::Result<Option<Target>> {
        let commit = self.hub.done_at(key.id);
        self.hub.read(|s| {
            if !key.task_only
                && let Some(crate::store::PlanState { author, step, .. }) = s.parsed_plan(key.id)?
            {
                if let Some(reason) = step.closed_message() {
                    return Ok(Some(Target::ClosedPlan(reason)));
                }
                if step == crate::store::PlanStep::User {
                    return Ok(Some(Target::Plan(author)));
                }
            }
            Ok(s.task(key.id)?.filter(|t| t.0 == "review").map(|_| Target::Task(commit)))
        })
    }

    pub(in crate::tui) fn refresh_review_draft(&mut self) {
        let Some(draft) = ReviewDraft::parse(self.input.text()) else {
            self.commands.review_draft = None;
            return;
        };
        let key = draft.key;
        if self.commands.review_draft.as_ref().is_none_or(|old| old.key != key) {
            self.commands.review_draft = Some(Selection { key, target: self.resolve_review(key).ok().flatten(), changed: false });
        }
    }

    pub(in crate::tui) fn bind_review_draft(&mut self) {
        self.commands.review_draft = None;
        self.refresh_review_draft();
    }

    /// A delivery or plan verdict can arrive while the draft stays open.
    pub(in crate::tui) fn review_target_changed(&mut self, id: i64) {
        // a plan's verdict or its wait for the person
        self.status_feed.stale();
        if let Some(old) = &self.commands.review_draft
            && old.key.id == id
            && !old.changed
            && self.resolve_review(old.key).is_ok_and(|now| now != old.target)
            && let Some(old) = &mut self.commands.review_draft
        {
            old.changed = true;
        }
    }

    pub(in crate::tui) fn review_hint(&self) -> Option<String> {
        let selected = self.commands.review_draft.as_ref().filter(|s| !s.changed)?;
        let target = selected.target.as_ref()?;
        let draft = ReviewDraft::parse(self.input.text()).filter(|draft| draft.key == selected.key)?;
        let id = draft.id();
        Some(match (draft.approve, target) {
            (true, Target::Plan(_)) => format!("Press Enter to approve plan {id}. You can add a note."),
            (true, Target::Task(_)) => format!("Press Enter to approve task {id}. You can add a note."),
            (false, Target::Plan(_)) => format!("Plan {id} is not sent back yet. Write what to fix, then press Enter."),
            (false, Target::Task(_)) => format!("Task {id} is not sent back yet. Write what to fix, then press Enter."),
            (_, Target::ClosedPlan(reason)) => reason.clone(),
        })
    }

    pub(in crate::tui) fn picked_task_verdict(&self, id: i64) -> Option<bool> {
        let selected = self.commands.review_draft.as_ref()?;
        let draft = ReviewDraft::parse(self.input.text())?;
        (selected.key == draft.key && draft.id() == id && !selected.changed && matches!(selected.target, Some(Target::Task(_)))).then_some(draft.approve)
    }

    /// This path keeps the composer and its inbox return path on refusal.
    pub(in crate::tui) fn submit_review_draft(&mut self) {
        self.input.emoji_word();
        let text = self.prepare_input(self.input.text());
        let text = text.trim();
        self.record_submission(text);
        if self.send_review(text) {
            if self.task_verdict_open() {
                // The restored drafts still use their paste marks.
                self.close_review_panel();
            } else {
                self.input.clear();
                self.pasted.clear();
            }
            self.sel = None;
        }
        self.refresh_review_draft();
    }

    pub(super) fn send_review(&mut self, text: &str) -> bool {
        let Some(draft) = ReviewDraft::parse(text) else {
            self.command_reply(USAGE.into());
            return false;
        };
        if !draft.approve && draft.note.is_empty() {
            self.command_reply("Write what to fix before sending it back.".into());
            return false;
        }
        let now = match self.resolve_review(draft.key) {
            Ok(now) => now,
            Err(e) => {
                self.error(format!("Could not read review target: {e}"));
                return false;
            }
        };
        if let Some(selected) = &mut self.commands.review_draft
            && selected.key == draft.key
            && (selected.changed || selected.target != now)
            && !matches!(now, Some(Target::ClosedPlan(_)))
        {
            selected.changed = true;
            self.command_reply("The review target changed. Open the review again, or retype its number.".into());
            return false;
        }
        let id = draft.id();
        match now {
            Some(Target::Plan(author)) => {
                let mut text = format!("@{author} re://{id} {}", if draft.approve { "approved" } else { "sent back" });
                if draft.note.is_empty() {
                    text.push('.');
                } else {
                    text.push_str(": ");
                    text.push_str(draft.note);
                }
                if !self.plan_followup(id, draft.approve, &mut text) {
                    self.command_reply(format!("Plan {id} could not be settled. Open the review again."));
                    return false;
                }
                self.submit(&text);
                true
            }
            Some(Target::Task(done)) => self.send_task_review(draft, done.as_deref()),
            Some(Target::ClosedPlan(reason)) => {
                self.command_reply(reason);
                false
            }
            None => {
                self.command_reply(format!("There is no task {id} in review or plan {id} waiting for approval."));
                false
            }
        }
    }

    fn send_task_review(&mut self, draft: ReviewDraft<'_>, done: Option<&str>) -> bool {
        let id = draft.id();
        self.notes.retain(|x| x.task != id || done.is_none_or(|d| d == x.commit));
        let noted: Vec<String> = self.notes.iter().filter(|x| x.task == id).map(|x| format!("{} {}", x.at, x.text)).collect();
        let noted: Vec<&str> = noted.iter().map(String::as_str).collect();
        let (findings, nits) = if draft.approve { (&[][..], &noted[..]) } else { (&noted[..], &[][..]) };
        let mut out = String::new();
        match crate::runtime::server::review_user(
            &self.hub,
            &self.paths.root,
            &self.paths.data,
            &self.opts.human,
            id,
            draft.approve,
            draft.note,
            findings,
            nits,
            done,
            &mut out,
        ) {
            Ok(sent) => {
                if sent {
                    self.notes.retain(|x| x.task != id);
                    self.read_task_verdict(id, i64::MAX);
                }
                self.command_reply(out);
                sent
            }
            Err(e) => {
                self.error(format!("database error: {e}"));
                false
            }
        }
    }
}
