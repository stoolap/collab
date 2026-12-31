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

use super::*;
use crate::store::{PR_WAIT_CHANGE, PrObservation, WAIT_RELEASE, WAIT_REPLY, WaitTarget};

/// Only a reply heading, not a reference in the body, answers a wait.
pub(crate) fn reply_target(body: &str) -> Option<i64> {
    let line = body.lines().next()?.trim_start();
    let bare = line.strip_prefix('@').and_then(|s| s.split_once(char::is_whitespace)).map_or(line, |(_, s)| s.trim_start());
    let rest = bare.strip_prefix("re://").or_else(|| bare.strip_prefix("re #"))?;
    let (id, _) = rest.split_once(char::is_whitespace)?;
    id.parse().ok()
}

pub(super) fn validate(st: &State, id: i64, new_parent: Option<i64>, wait: TaskWait, seen: i64, pr_mode: bool) -> stoolap::Result<Result<(), String>> {
    let s = &st.session;
    let why = match wait {
        TaskWait::Task(target) => match s.wait_target(target)? {
            None => format!("There is no task {target}."),
            Some(t) if !pr_mode && t.pr.is_some() => format!("Task {target} delivers a PR. Collab does not track its merge here."),
            Some(t) if t.status == "dropped" => format!("Task {target} was dropped."),
            Some(t) if t.status == "done" && !t.checking && (t.no_commit || t.sha.is_none()) => format!("Task {target} is already complete."),
            _ if s.wait_cycle(id, target, new_parent)? => format!("Task {id} cannot wait for task {target}: it would create a cycle."),
            _ => return Ok(Ok(())),
        },
        TaskWait::Reply(question) | TaskWait::HeldReply { question, .. } => {
            let Some(person) = st.person.as_deref() else { return Ok(Err("There is no user to answer the question.".into())) };
            let record = if question <= seen { s.message_at(question)? } else { None };
            if !record.is_some_and(|(by, kind, body)| {
                let mut to_person = false;
                for_each_addressed(&body, |n| to_person |= n == person);
                by != person && by != SYSTEM && addressed(st, &by) && to_person && (kind == "question" || body.trim_end().ends_with('?'))
            }) {
                format!("Message #{question} is not a question to {person} from a member, or you have not read it.")
            } else if let Some(reply) = s.wait_replies(question, person, |body| reply_target(body) == Some(question))? {
                format!("{person} already answered question #{question} in reply #{reply}.")
            } else {
                return Ok(Ok(()));
            }
        }
    };
    Ok(Err(why))
}

impl Hub {
    pub(crate) fn notice_pr_follow_error(&self, error: &str, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
        if let Some(st) = self.lock_until(&self.state, stop) {
            self.insert_locked(st, SYSTEM, "task", &format!("Could not follow origin/main: {error}"), None, None, &About::default())?;
        }
        Ok(())
    }

    fn is_pr_wait(&self, session: &Session, wait: Option<TaskWait>) -> stoolap::Result<bool> {
        if self.pr_main_flow()
            && let Some(TaskWait::Task(target)) = wait
        {
            return Ok(session.wait_target(target)?.is_some_and(|t| t.pr.is_some()));
        }
        Ok(false)
    }

    pub(crate) fn observe_pr_wait(&self, was: &WaitTarget, got: PrObservation<'_>, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
        let (Some(pr), Some(st)) = (was.pr, self.lock_until(&self.state, stop)) else { return Ok(()) };
        let wait = TaskWait::Task(was.id);
        let ids = st.session.waiting_on_task(was.id)?;
        drop(st);
        for id in ids {
            let Some(mut st) = self.lock_until(&self.state, stop) else { break };
            if st.session.task_wait(id)? != Some(wait)
                || !st.session.wait_target(was.id)?.is_some_and(|now| now.status == "done" && now.sha == was.sha && now.pr == was.pr && !now.checking)
            {
                continue;
            }
            let author = st.session.author(id)?;
            let mut about = About::of(SYSTEM, Some(id), Some(PR_WAIT_CHANGE));
            if valid_name(&author) && author != SYSTEM && st.person.as_deref() != Some(author.as_str()) {
                about.whom = Some(author);
            }
            let body = match got {
                PrObservation::Open => String::new(),
                PrObservation::Closed => format!("PR #{pr} closed without a merge. Task {id} stays waiting."),
                PrObservation::Different(head) => {
                    let approved = was.sha.as_deref().unwrap_or_default();
                    format!("PR #{pr} merged a different commit. Approved {approved}, merged {head}. Task {id} stays waiting.")
                }
                PrObservation::Error(why) => format!("{why} Task {id} stays waiting. The user can clear it with `/task-wait {id}`."),
            };
            if stop() {
                break;
            }
            let (changed, notify) = st.session.save_pr_wait(was, got, st.next_msg, &body, &about)?;
            st.board_ok &= !changed;
            if notify {
                self.publish_task_wakes(st, &body, &[about], true);
            }
        }
        Ok(())
    }

    pub(crate) fn change_task_wait(
        &self,
        id: i64,
        who: &str,
        wait: Option<TaskWait>,
        seen: i64,
        open_writer: Option<&str>,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<Result<bool, String>> {
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return Ok(Err("The edit was stopped before it was saved.".into())) };
        let Some((status, owner, title, _)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        let author = st.session.author(id)?;
        let is_person = st.person.as_deref() == Some(who);
        let old = st.session.task_wait(id)?;
        let restricted = matches!(old, Some(TaskWait::HeldReply { .. })) || self.is_pr_wait(&st.session, old)?;
        if restricted && who != author && !is_person {
            return Ok(Err(format!("Task {id}: only @{author} or the user can change this wait.")));
        }
        let has_task = owner.as_deref() == Some(who) || (status == "open" && author == who);
        let can_clear = has_task || author == who || role_of(&st.roles, who) == Some(Role::Advisor);
        let author_replaces_hold = who == author && restricted;
        if !matches!(status.as_str(), "open" | "claimed") || !(is_person || if wait.is_some() { has_task || author_replaces_hold } else { can_clear }) {
            return Ok(Err(format!(
                "Task {id}: only the owner or the author of an unclaimed task can set a wait. Its owner, author or an advisor can clear it."
            )));
        }
        if old == wait {
            return Ok(Ok(false));
        }
        if stop() || self.is_stopping() {
            return Ok(Err("The edit was stopped before it was saved.".into()));
        }
        if let Some(wait) = wait {
            if let Err(why) = validate(&st, id, None, wait, seen, self.pr_main_flow())? {
                return Ok(Err(why));
            }
            st.session.set_task_wait(id, wait)?;
            st.board_ok = false;
            let reason = wait.reason(st.person.as_deref().unwrap_or("the user"));
            let body = format!("@{who} set a wait on task {id}: {reason}.");
            self.insert_locked(st, SYSTEM, "task", &body, Some(who), None, &About::of(who, Some(id), Some("task.wait.set")))?;
        } else if let Some(old) = old {
            let mut to = self.wait_recipients(&st, id, owner.as_deref(), &title, &author, open_writer)?;
            to.retain(|to| to != who);
            let body = format!("@{who} cleared the wait for task {id}.");
            let notices = wait_notices(id, who, to);
            self.publish_wait(st, id, old, None, &body, &notices, true, status == "open")?;
        }
        Ok(Ok(true))
    }

    pub(crate) fn claim_wait_reason(&self, id: i64) -> stoolap::Result<Option<String>> {
        let st = self.lock();
        let Some(wait) = st.session.task_wait(id)? else { return Ok(None) };
        let Some((_, owner, ..)) = st.session.task(id)? else { return Ok(None) };
        let author = st.session.author(id)?;
        let who = if matches!(wait, TaskWait::HeldReply { .. }) || self.is_pr_wait(&st.session, Some(wait))? {
            if addressed(&st, &author) { format!("@{author} or the user") } else { "The user".into() }
        } else {
            match owner {
                Some(o) if o != author => format!("@{o}, @{author} or an advisor"),
                _ => format!("@{author} or an advisor"),
            }
        };
        let reason = wait.reason(st.person.as_deref().unwrap_or("the user"));
        Ok(Some(format!("Task {id}: {reason}. {who} can clear the wait. Take another task.")))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn release_task_wait(
        &self,
        id: i64,
        wait: TaskWait,
        outcome: &str,
        open_writer: Option<&str>,
        expected: Option<&WaitTarget>,
        live: bool,
        stop: &dyn Fn() -> bool,
    ) -> stoolap::Result<()> {
        let Some(st) = self.lock_until(&self.state, stop) else { return Ok(()) };
        let Some((status, owner, title, _)) = st.session.task(id)? else { return Ok(()) };
        if !matches!(status.as_str(), "open" | "claimed") {
            return st.session.clear_task_wait(id);
        }
        if let Some(was) = expected
            && !st.session.wait_target(was.id)?.is_some_and(|now| {
                now.status == was.status && now.sha == was.sha && now.pr == was.pr && now.no_commit == was.no_commit && now.checking == was.checking
            })
        {
            return Ok(());
        }
        let author = st.session.author(id)?;
        let to = self.wait_recipients(&st, id, owner.as_deref(), &title, &author, open_writer)?;
        let body = format!("Task {id} is no longer waiting. {outcome}");
        let notices = wait_notices(id, SYSTEM, to);
        if stop() {
            return Ok(());
        }
        self.publish_wait(st, id, wait, None, &body, &notices, live, status == "open")
    }

    fn wait_recipients(&self, st: &State, id: i64, owner: Option<&str>, title: &str, author: &str, writer: Option<&str>) -> stoolap::Result<Vec<String>> {
        if owner.is_none() && self.quick_due() && st.session.is_queued_quick(id)? {
            return Ok(Vec::new());
        }
        Ok(recipients(st, owner, title, author, writer))
    }

    pub(crate) fn note_task_wait_reply(&self, id: i64, question: i64, reply: i64, live: bool) -> stoolap::Result<()> {
        let st = self.lock();
        let wait = TaskWait::HeldReply { question, reply: None };
        if st.session.task_wait(id)? != Some(wait) {
            return Ok(());
        }
        let author = st.session.author(id)?;
        let mut about = About::of(SYSTEM, Some(id), Some(WAIT_REPLY));
        about.whom = addressed(&st, &author).then_some(author);
        let body = format!(
            "Reply #{reply} to question #{question} arrived. Task {id} stays held. Read the reply. Call task_wait with id {id} and no target to release it."
        );
        self.publish_wait(st, id, wait, Some(reply), &body, &[about], live, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_wait(
        &self,
        mut st: MutexGuard<'_, State>,
        id: i64,
        wait: TaskWait,
        answer: Option<i64>,
        body: &str,
        notices: &[About],
        live: bool,
        reopen: bool,
    ) -> stoolap::Result<()> {
        if st.session.finish_task_wait(id, wait, answer, st.next_msg, body, notices, reopen)? {
            st.board_ok = false;
            self.publish_task_wakes(st, body, notices, live);
        }
        Ok(())
    }

    pub(super) fn publish_task_wakes(&self, mut st: MutexGuard<'_, State>, body: &str, notices: &[About], live: bool) {
        if let [about] = notices {
            let wake = if live { about.whom.as_deref() } else { None };
            self.publish_locked(st, SYSTEM, "task", body, None, wake, about, false);
            return;
        }
        let listener = self.listener.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut posts = Vec::new();
        let mut woke = false;
        for about in notices {
            let wake = if live { about.whom.as_deref() } else { None };
            let (addressed, post) = self.published(&mut st, SYSTEM, "task", body, None, wake, about, false, listener.is_some());
            woke |= addressed;
            posts.extend(post);
        }
        drop(st);
        if woke {
            self.wake.notify_all();
        }
        if let Some(tx) = listener {
            for post in posts {
                let _ = tx.send(post);
            }
        }
    }
}

fn wait_notices(id: i64, actor: &str, to: Vec<String>) -> Vec<About> {
    if to.is_empty() {
        return vec![About::of(actor, Some(id), Some(WAIT_RELEASE))];
    }
    to.into_iter().map(|name| About { whom: Some(name), ..About::of(actor, Some(id), Some(WAIT_RELEASE)) }).collect()
}

fn recipients(st: &State, owner: Option<&str>, title: &str, author: &str, writer: Option<&str>) -> Vec<String> {
    if let Some(owner) = owner {
        return vec![owner.to_owned()];
    }
    let mut to = None;
    for_each_addressed(title, |name| {
        if to.is_none() && addressed(st, name) {
            to = Some(name.to_owned());
        }
    });
    match to.as_deref() {
        Some("all") => voters(st),
        Some(_) => to.into_iter().collect(),
        None => {
            (role_of(&st.roles, author) == Some(Role::Writer) && addressed(st, author)).then_some(author).or(writer).into_iter().map(str::to_owned).collect()
        }
    }
}
