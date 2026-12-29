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
use crate::runtime::server::review::{Crew, pick_reviewer, taker};
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};

pub(crate) struct QuickTask {
    pub title: String,
    pub author: String,
    pub accept: String,
    pub parent: Option<i64>,
    pub follows: Option<i64>,
    pub seen: i64,
    pub source: Option<QuickSource>,
}

pub(crate) enum QuickSource {
    Direct(String),
    Message(i64),
}

pub(crate) struct QuickCall {
    pub task: QuickTask,
    pub stop: Arc<AtomicBool>,
    pub ahead: Option<String>,
    pub reply: Sender<Result<Option<i64>, String>>,
}

const STOPPED: &str = "Stopped before adding the task.";

impl Hub {
    pub(crate) fn set_quick_calls(&self, tx: Sender<QuickCall>) {
        let _ = self.quick_calls.set(tx);
    }

    /// Ask the event loop, which owns member activity, to add and assign the task.
    /// Headless groups with only independently connected members use ordinary tasks.
    pub(crate) fn call_quick(self: &Arc<Self>, task: QuickTask, root: &Path, stop: impl Fn() -> bool) -> Result<Option<i64>, String> {
        let Some(tx) = self.quick_calls.get() else {
            return self.add_quick(task, &[], &[], None, stop);
        };
        let work = self.question_call(&task.author);
        let stopped = || self.is_stopping() || work.stop.load(Ordering::Acquire) || stop();
        let ahead = quick_ahead(root, &stopped);
        if stopped() {
            return Err(STOPPED.into());
        }
        let (reply, recv) = channel();
        tx.send(QuickCall { task, stop: work.stop.clone(), ahead, reply }).map_err(|_| STOPPED.to_owned())?;
        loop {
            match recv.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) if !stopped() => {}
                _ => {
                    work.stop.store(true, Ordering::Release);
                    return Err(STOPPED.into());
                }
            }
        }
    }

    pub(crate) fn quick_due(&self) -> bool {
        self.quick_due.load(Ordering::Acquire)
    }

    pub(crate) fn quick_blocked(&self, name: &str) -> bool {
        let st = self.lock();
        st.idle_tasks.held || st.idle_tasks.held_members.iter().any(|n| n == name)
    }

    pub(crate) fn return_quick(&self, id: i64, who: &str, to: &str, reason: &str, stopped: impl Fn() -> bool) -> Result<bool, String> {
        let stopped = || stopped() || self.is_stopping();
        let Some(mut st) = self.lock_until(&self.state, stopped) else { return Err("Stopped before returning the task.".into()) };
        let Some(request) = st.session.quick_request(id, who).map_err(database)? else { return Ok(false) };
        let about = About { whom: Some(to.into()), ..About::of(who, Some(id), Some(crate::store::DROP_QUICK)) };
        let mut body = format!("@{who} gave quick task {id} back: {reason}\n@{to}: Handle its request as an ordinary request.");
        crate::runtime::wake::quick_request(&mut body, &request.title, request.accept.as_deref(), request.source.as_deref());
        if stopped() {
            return Err("Stopped before returning the task.".into());
        }
        if !st.session.return_quick(id, st.next_msg, reason, &body, &about).map_err(database)? {
            return Ok(false);
        }
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "drop", &body, None, Some(to), &about, false);
        Ok(true)
    }

    pub(crate) fn add_quick(
        &self,
        task: QuickTask,
        managed: &[String],
        available: &[String],
        ahead: Option<&str>,
        stop: impl Fn() -> bool,
    ) -> Result<Option<i64>, String> {
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return Err(STOPPED.into()) };
        let (re, mut tasks) = refs(&task.title);
        tasks.extend(task.parent);
        tasks.extend(task.follows);
        if behind(&st, &task.author, task.seen, re, None, &tasks) {
            return Ok(None);
        }
        if let Some(why) = no_followed(&st, task.follows).map_err(database)? {
            return Err(why);
        }
        let source = match &task.source {
            Some(QuickSource::Direct(text)) => Some(format!("#{} {}\n{text}", st.next_msg, task.author)),
            Some(QuickSource::Message(id)) => {
                let Some((author, _, body)) = st.session.message_at(*id).map_err(database)? else {
                    return Err(format!("Source message #{id} is no longer available."));
                };
                Some(format!("#{id} {author}\n{body}"))
            }
            None => None,
        };
        if managed.is_empty() || (ahead.is_none() && !available.is_empty()) {
            drop(st);
            let title = match &task.source {
                Some(QuickSource::Direct(text)) => text,
                _ => &task.title,
            };
            let wake = taker(self, &task.author, false);
            let accept: Vec<_> = task.accept.lines().collect();
            return self
                .add_task_wait(title, &task.author, task.parent, task.follows, &accept, task.seen, None, wake.as_deref(), &mut String::new(), None, stop)
                .map_err(database)?;
        }
        let owner = if !self.quick_due() || st.session.next_quick().map_err(database)?.is_none() {
            pick(&st, managed, available, ahead, !self.api_spend.is_api()).map_err(database)?
        } else {
            None
        };
        if stop() || self.is_stopping() {
            return Err(STOPPED.into());
        }
        let id = st.next_task;
        let step = owner.as_ref().map(|_| crate::store::QUICK_TAKEN);
        let about = About { whom: owner, ..About::of(&task.author, Some(id), step) };
        let mut body = match &about.whom {
            Some(owner) => format!("@{owner} got quick task {id}"),
            None => format!("@{} added task {id}", task.author),
        };
        if let Some(parent) = task.parent {
            let _ = write!(body, " (part of {parent})");
        }
        if let Some(follows) = task.follows {
            let _ = write!(body, " (follows {follows})");
        }
        let _ = write!(body, ": {}", task.title);
        criteria(&mut body, &task.accept);
        if about.whom.is_none() {
            body.push_str("\nQuick task waits for a writer.");
        }
        // `read before` can show the full direct request even when its wake is cut.
        if let Some(QuickSource::Direct(text)) = &task.source
            && *text != task.title
        {
            let _ = write!(body, "\n\n{text}");
        }
        let new = crate::store::NewQuick { title: &task.title, parent: task.parent, follows: task.follows, accept: &task.accept, source: source.as_deref() };
        st.session.save_quick(st.next_msg, &about, &body, Some(new)).map_err(database)?;
        if about.whom.is_none() {
            self.quick_due.store(true, Ordering::Release);
        }
        st.next_task += 1;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "task", &body, Some(&task.author), about.whom.as_deref(), &about, false);
        Ok(Some(id))
    }

    pub(crate) fn dispatch_quick(&self, managed: &[String], available: &[String], ahead: Option<&str>) -> stoolap::Result<()> {
        let stop = || self.is_stopping();
        let Some(mut st) = self.lock_until(&self.state, stop) else { return Ok(()) };
        if st.paused || st.restarting || st.idle_tasks.held || (available.is_empty() && !managed.is_empty()) {
            return Ok(());
        }
        let Some((id, title, accept)) = st.session.next_quick()? else {
            self.quick_due.store(st.session.has_queued_quick()?, Ordering::Release);
            return Ok(());
        };
        let owner = pick(&st, managed, available, ahead, !self.api_spend.is_api())?;
        if stop() || (owner.is_none() && !managed.is_empty() && ahead.is_some()) {
            return Ok(());
        }
        let (kind, who, step, mut body) = match owner {
            Some(owner) => ("claim", Some(owner.clone()), Some(crate::store::QUICK_TAKEN), format!("@{owner} got quick task {id}: {title}")),
            None => ("task", None, None, format!("Task {id} opened as an ordinary task: {title}")),
        };
        criteria(&mut body, &accept);
        let about = About { whom: who, ..About::of(SYSTEM, Some(id), step) };
        st.session.save_quick(st.next_msg, &about, &body, None)?;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, kind, &body, None, about.whom.as_deref(), &about, false);
        Ok(())
    }
}

fn criteria(body: &mut String, accept: &str) {
    for line in accept.lines() {
        let _ = write!(body, "\n- accept: {line}");
    }
}

fn database(e: stoolap::Error) -> String {
    format!("database error: {e}")
}

/// The most the branch query takes. Without its answer the task gets no
/// writer, and a git start alone can pass 200 ms on a busy Windows machine.
const BRANCH_GIT_TIME: Duration = Duration::from_secs(5);

/// Read the member branches before the app takes the task lock. It waits for
/// Git, so do not call it on the app's thread.
pub(crate) fn quick_ahead(root: &Path, stop: &dyn Fn() -> bool) -> Option<String> {
    let prefix = format!("refs/heads/{}", crate::platform::git::branches());
    git_out_within(root, &["for-each-ref", "--no-merged=HEAD", "--format=%(refname:strip=2)", &prefix], BRANCH_GIT_TIME, stop)
}

fn pick(st: &State, managed: &[String], available: &[String], ahead: Option<&str>, openai_plan: bool) -> stoolap::Result<Option<String>> {
    let Some(ahead) = ahead else { return Ok(None) };
    let writer = |name| role_of(&st.roles, name) == Some(Role::Writer);
    let writers = managed.iter().any(|name| writer(name));
    let mut names: Vec<_> = available
        .iter()
        .filter(|name| (!writers || writer(name)) && !st.signed_out.contains(name) && !st.idle_tasks.held_members.contains(name) && !st.idle_tasks.held)
        .cloned()
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    let mut held = Vec::new();
    st.session.held(&mut held)?;
    names.retain(|name| !held.iter().any(|task| task.owner == *name || task.reviewer.as_ref() == Some(name)));
    if names.is_empty() {
        return Ok(None);
    }
    // A quick review must never include an earlier, unmerged change on the branch.
    names.retain(|name| !ahead.lines().filter_map(crate::platform::git::branch_member).any(|member| member == name));
    let now = Instant::now();
    let warm = st.agents.iter().filter(|s| s.warm.is_some_and(|w| w > now)).map(|s| s.name.clone()).collect();
    let plan = st.pays.iter().filter(|(_, p)| *p == Pays::Plan || *p == Pays::OpenAi && openai_plan).map(|(n, _)| n.clone()).collect();
    let crew = Crew { names, warm, plan, roles: st.roles.clone() };
    pick_reviewer(&st.session, &crew, Role::Writer, "", "")
}
