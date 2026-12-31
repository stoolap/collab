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

//! Tasks and their notices: adds a task, changes its title or criteria,
//! brings a scheduled one on the board, and lists the settled ones.

use super::*;

/// Why a new task cannot follow task `follows`: there is none.
pub(super) fn no_followed(st: &State, follows: Option<i64>) -> stoolap::Result<Option<String>> {
    Ok(match follows {
        Some(id) if st.session.task(id)?.is_none() => Some(format!("There is no task {id}.")),
        _ => None,
    })
}

impl Hub {
    /// Adds a task under the next id and announces it, as `author` did;
    /// returns the id. Like a post, it is refused (`None`) when someone
    /// other than `author` wrote after message `seen`: two members woken by
    /// the same message would otherwise each add the same work. The check,
    /// the task and its notice are one step under the lock. A subtask names
    /// its `parent`. Its `accept` criteria, if any, are kept with it and said
    /// in the notice. `body` is scratch space for the notice.
    pub fn add_task(&self, title: &str, author: &str, parent: Option<i64>, accept: &[&str], seen: i64, body: &mut String) -> stoolap::Result<Option<i64>> {
        self.add_task_due(title, author, parent, accept, seen, None, None, body)
    }

    /// [`add_task`](Self::add_task) with a `due` time: then it waits off the
    /// board until that time (unix seconds), held for the owner given with
    /// it if any, and [`fire_due`](Self::fire_due) brings it on. Its notice
    /// wakes `wake`, told to claim it if it can.
    #[allow(clippy::too_many_arguments)]
    pub fn add_task_due(
        &self,
        title: &str,
        author: &str,
        parent: Option<i64>,
        accept: &[&str],
        seen: i64,
        due: Option<(i64, Option<&str>)>,
        wake: Option<&str>,
        body: &mut String,
    ) -> stoolap::Result<Option<i64>> {
        self.add_task_wait(title, author, parent, None, accept, seen, due, wake, body, None, || false).map(|result| result.ok().flatten())
    }

    /// [`add_task_due`](Self::add_task_due) with a wait, and with the task
    /// it `follows`: an earlier one in any state, which does not change.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_task_wait(
        &self,
        title: &str,
        author: &str,
        parent: Option<i64>,
        follows: Option<i64>,
        accept: &[&str],
        seen: i64,
        due: Option<(i64, Option<&str>)>,
        wake: Option<&str>,
        body: &mut String,
        wait: Option<TaskWait>,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<Result<Option<i64>, String>> {
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return Ok(Err("Stopped before adding the task.".into())) };
        // the same work: what it comes from, a part of the same task or one
        // that follows the same task
        let (re, mut tasks) = refs(title);
        tasks.extend(parent);
        tasks.extend(follows);
        if behind(&st, author, seen, re, None, &tasks) {
            return Ok(Ok(None));
        }
        if let Some(why) = no_followed(&st, follows)? {
            return Ok(Err(why));
        }
        let id = st.next_task;
        let criteria = (!accept.is_empty()).then(|| accept.join("\n"));
        if let Some(wait) = wait
            && let Err(why) = task_waits::validate(&st, id, parent, wait, seen, self.pr_main_flow())?
        {
            return Ok(Err(why));
        }
        if stop() || self.is_stopping() {
            return Ok(Err("Stopped before adding the task.".into()));
        }
        st.board_ok = false;
        if let Some(wait) = wait {
            st.session.add_waiting_task(id, title, author, parent, criteria.as_deref(), wait, follows)?;
        } else {
            st.session.add_task_due(id, title, author, parent, criteria.as_deref(), due, follows)?;
        }
        st.next_task += 1;
        body.clear();
        let _ = write!(body, "@{author} added task {id}");
        if let Some(p) = parent {
            let _ = write!(body, " (part of {p})");
        }
        if let Some(f) = follows {
            let _ = write!(body, " (follows {f})");
        }
        if let Some((at, owner)) = due {
            let _ = write!(body, ", scheduled for {}", local_time(at));
            if let Some(o) = owner {
                let _ = write!(body, " for @{o}");
            }
        }
        let _ = write!(body, ": {title}");
        for c in accept {
            let _ = write!(body, "\n- accept: {c}");
        }
        if let Some(w) = wake {
            let _ = write!(body, "\n@{w}: task {id} is open; claim it if you can take it.");
        }
        let about = About { whom: wake.map(str::to_owned), ..About::of(author, Some(id), None) };
        self.insert_locked(st, SYSTEM, "task", body, Some(author), wake, &about)?;
        Ok(Ok(Some(id)))
    }

    /// Replaces the author's criteria without removing a review command.
    #[cfg(test)]
    pub(in crate::runtime) fn task_accept(&self, id: i64, author: &str, accept: &str, stop: impl Fn() -> bool) -> stoolap::Result<Result<bool, String>> {
        let edit = self.edit_task_accept(id, author, accept.lines().collect(), false, stop)?;
        Ok(edit.map(|reply| reply.starts_with("Changed")))
    }

    /// The effort line alone changes only the effort. An advisor can set it on
    /// any task that is not closed. Other lines without it keep the effort.
    pub(in crate::runtime) fn edit_task_accept(
        &self,
        id: i64,
        author: &str,
        mut lines: Vec<&str>,
        add: bool,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<Result<String, String>> {
        use crate::store::{effort_change, effort_refused, take_effort, task_criteria, task_effort, with_effort};
        let stopped = || Ok(Err("The edit was stopped before it was saved.".into()));
        let given = match take_effort(&mut lines) {
            Ok(given) => given,
            Err(why) => return Ok(Err(why)),
        };
        let effort_only = given.is_some() && lines.is_empty();
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return stopped() };
        let Some((status, owner, ..)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        let stored = st.session.accept(id)?;
        let old = task_effort(&stored);
        let effort = given.unwrap_or(old);
        // an author may send the stored line back among its criteria
        if (effort_only || effort != old) && role_of(&st.roles, author) != Some(Role::Advisor) {
            return Ok(Err(effort_refused(effort)));
        }
        if !effort_only && st.session.author(id)? != author {
            return Ok(Err(format!("Only the author of task {id} can change its acceptance criteria.")));
        }
        let before: Vec<&str> = task_criteria(&stored).collect();
        let lines: Vec<&str> =
            if effort_only || add { before.iter().copied().chain(lines.into_iter().filter(|line| !before.contains(line))).collect() } else { lines };
        let same = lines == before;
        if !matches!(status.as_str(), "open" | "claimed" | "scheduled") && !(status == "review" && same && given.is_some()) {
            return Ok(Err(if effort_only {
                format!("Task {id} is {status}. Set the effort only on a task that is not closed.")
            } else {
                format!("Task {id} is {status}. Change criteria only on open, claimed or scheduled tasks.")
            }));
        }
        let required = st.session.review_accept(id, &stored)?;
        if let Some(line) = required.lines().find(|line| !lines.contains(line)) {
            return Ok(Err(format!("Keep the review command in task {id}: {line}")));
        }
        if same && effort == old {
            return Ok(Ok(if effort_only {
                format!("The effort of task {id} is unchanged.")
            } else {
                format!("Acceptance criteria for task {id} are unchanged.")
            }));
        }
        let what = if same { format!("the effort of task {id}.") } else { format!("acceptance criteria for task {id}.") };
        let mut body = format!("@{author} changed {what}");
        let mut reply = format!("Changed {what}");
        if effort != old {
            let change = effort_change(old, effort);
            let _ = write!(body, "\n{change}");
            let _ = write!(reply, " {change}.");
        }
        // an effort wakes nobody: the owner's work stays as it is
        let (step, whom) = if same { ("task.effort", None) } else { ("task.accept", owner) };
        if !same {
            task_edit::criteria_change(&mut body, &before.join("\n"), &lines.join("\n"));
        }
        let accept = with_effort(&lines, effort);
        let about = About { whom: whom.clone(), ..About::of(author, Some(id), Some(step)) };
        if stop() || self.is_stopping() {
            return stopped();
        }
        st.session.post_task_accept(id, &accept, &required, st.next_msg, &body, &about)?;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "task", &body, Some(author), whom.as_deref().filter(|o| *o != author), &about, false);
        Ok(Ok(reply))
    }

    pub(in crate::runtime) fn task_rename(&self, id: i64, author: &str, title: &str, stop: impl Fn() -> bool) -> stoolap::Result<Result<bool, String>> {
        let stopped = || Ok(Err("The rename was stopped before it was saved.".into()));
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return stopped() };
        let Some((status, owner, before, ..)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        if st.session.author(id)? != author {
            return Ok(Err(format!("Only the author of task {id} can rename it.")));
        }
        if !matches!(status.as_str(), "open" | "claimed") {
            return Ok(Err(format!("Task {id} is {status}. Rename only open or claimed tasks.")));
        }
        let title = match task_edit::keep_source(title, &before) {
            Ok(title) => title,
            Err(reason) => return Ok(Err(reason.into())),
        };
        if before == title {
            return Ok(Ok(false));
        }
        let body = format!("@{author} renamed task {id}.\nBefore: {before}\nAfter: {title}");
        let about = About { whom: owner.clone(), ..About::of(author, Some(id), Some("task.rename")) };
        if stop() || self.is_stopping() {
            return stopped();
        }
        st.session.post_task_rename(id, &title, st.next_msg, &body, &about)?;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "task", &body, Some(author), owner.as_deref().filter(|o| *o != author), &about, false);
        Ok(Ok(true))
    }

    /// Brings the scheduled tasks due by `now` (unix seconds) on the board:
    /// one held for an owner is claimed by it and wakes it, any other is
    /// open and wakes its author when a member, else everyone: one member
    /// is enough to take it. Returns how many came on.
    pub fn fire_due(&self, now: i64) -> stoolap::Result<usize> {
        let mut due = Vec::new();
        let members;
        {
            let mut st = self.lock();
            st.session.due_tasks(now, &mut due)?;
            due.retain(|(id, _, owner, _)| st.session.open_due(*id, owner.is_some()).unwrap_or(false));
            if !due.is_empty() {
                st.board_ok = false;
            }
            members = voters(&st);
        }
        for (id, title, owner, author) in &due {
            let to = owner.as_deref().or(members.contains(author).then_some(author.as_str()));
            let body = match (owner, to) {
                (Some(o), _) => format!("task {id} is due now and yours, @{o}: {title}"),
                (None, Some(a)) => format!("task {id} is due now and open, @{a}: {title}"),
                (None, None) => format!("@all task {id} is due now and open: {title}"),
            };
            self.notice_to("task", &body, Some(to.unwrap_or("all")), About::of(SYSTEM, Some(*id), Some("task.due")))?;
        }
        Ok(due.len())
    }

    /// Task `id`'s parts that left the board: id, status, title. Reads
    /// only: the board stays cached.
    pub fn settled_parts(&self, id: i64, out: &mut Vec<(i64, String, String)>) -> stoolap::Result<()> {
        self.lock().session.settled_parts(id, out)
    }

    /// The last `n` tasks done that are no task's part: id, title, owner.
    /// For the person's board only; a member's read has none of them.
    pub fn finished(&self, n: usize, out: &mut Vec<(i64, String, Option<String>)>) -> stoolap::Result<()> {
        self.lock().session.finished(n, out)
    }

    /// collab's last `limit` notices of tasks' ways to the main checkout,
    /// for the Tape's task lanes.
    pub fn flow(&self, limit: i64, out: &mut Vec<(String, String, i64, About)>) -> stoolap::Result<()> {
        self.lock().session.flow(limit, out)
    }
}
