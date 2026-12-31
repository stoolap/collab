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

//! Messages from the post to the wake: holds back an author who has not
//! read what bears on it, stores the message, and wakes whom it mentions.

use super::*;

/// A message as it was posted, for the listener.
pub struct Posted {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
    /// The members it mentions (`all` stands for everyone); none for collab's notices.
    pub mentions: Vec<String>,
    pub about: About,
}

/// What a message a member or the user wrote is about, as `behind` weighs it.
pub(super) struct Said {
    id: i64,
    by: String,
    /// The members it names or wakes; `all` for everyone.
    names: Vec<String>,
    /// Its body names `@all`: it asks each member.
    to_all: bool,
    /// The message it answers or comes from, and the tasks it names.
    re: Option<i64>,
    tasks: Vec<i64>,
}

/// How many of `Said` are kept: a member further behind is held back by any.
pub(super) const SAID: usize = 500;

/// The message `text` answers ("re #N", re://N) or a task comes from
/// ("(from #N)"), and the tasks it names ("task N", "part of N",
/// "(follows N)"), each as a word of its own.
pub(super) fn refs(text: &str) -> (Option<i64>, Vec<i64>) {
    let numbers = |mark: &'static str| {
        text.match_indices(mark).filter_map(move |(at, _)| {
            let word = !text[..at].chars().next_back().is_some_and(char::is_alphanumeric);
            let rest = &text[at + mark.len()..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            rest[..digits].parse::<i64>().ok().filter(|_| word).map(|n| (at, n))
        })
    };
    let re = ["re #", "re://", "(from #"].into_iter().flat_map(numbers).min_by_key(|&(at, _)| at).map(|(_, n)| n);
    let tasks = ["task ", "Task ", "part of ", "(follows "].into_iter().flat_map(numbers).map(|(_, n)| n).collect();
    (re, tasks)
}

/// Whether `author`, who has read up to `seen`, must read first what others
/// wrote since: one naming it, answering the message `re`, or naming one of
/// `tasks`. Past what `said` keeps, anything. With `asker`, only its own
/// answers to `re` count: the others answer a question to @all each.
pub(super) fn behind(st: &State, author: &str, seen: i64, re: Option<i64>, asker: Option<&str>, tasks: &[i64]) -> bool {
    if st.last_said <= seen || st.last_said_by == author {
        return false;
    }
    if st.said.len() == SAID && st.said.front().is_some_and(|m| m.id > seen) {
        return true;
    }
    st.said.iter().rev().take_while(|m| m.id > seen).any(|m| {
        m.by != author
            && (m.names.iter().any(|n| n == author || n == "all")
                || re.is_some() && m.re == re && asker.is_none_or(|a| m.by == a)
                || m.tasks.iter().any(|t| tasks.contains(t)))
    })
}

impl Hub {
    /// Inserts a message, records whom it mentions and wakes them.
    pub fn post(&self, author: &str, kind: &str, body: &str) -> stoolap::Result<i64> {
        self.post_about(author, kind, body, &About::default())
    }

    /// `post` with what it is about: a plan from plan mode, its step and reviewer.
    pub fn post_about(&self, author: &str, kind: &str, body: &str, about: &About) -> stoolap::Result<i64> {
        Ok(self.insert(self.lock(), author, kind, body, i64::MAX, None, None, about)?.expect("never behind"))
    }

    /// Takes back `author`'s message `id`: no `read` shows it any more.
    pub fn unpost(&self, id: i64, author: &str) -> stoolap::Result<()> {
        let st = self.lock();
        if st.person.as_deref() == Some(author) {
            if st.session.unpost_question_reply(id, author, reply_target)? {
                self.open_questions_version.fetch_add(1, Ordering::Release);
            }
            Ok(())
        } else {
            st.session.unpost(id, author)
        }
    }

    /// Like `post`, but writes nothing and returns `None` when someone other
    /// than `author` wrote after message `seen`: the author would answer
    /// without having read it. A new task counts as its author writing, as
    /// someone may have taken the work; collab's other notices (a done, a
    /// review, a claim, a join) do not: a post rarely answers them, and each
    /// refusal sends the whole post again.
    pub(crate) fn post_unless_behind(&self, author: &str, kind: &str, body: &str, seen: i64, stop: impl Fn() -> bool) -> Result<Option<i64>, String> {
        let Some(st) = self.lock_until(&self.state, &stop) else { return Err("Stopped before posting.".into()) };
        if stop() || self.is_stopping() {
            return Err("Stopped before posting.".into());
        }
        self.insert(st, author, kind, body, seen, None, None, &About::default()).map_err(|e| format!("database error: {e}"))
    }

    /// collab's notice about `about`; it wakes `wake` and holds back no one's post.
    pub fn notice_to(&self, kind: &str, body: &str, wake: Option<&str>, about: About) -> stoolap::Result<i64> {
        Ok(self.insert(self.lock(), SYSTEM, kind, body, i64::MAX, None, wake, &about)?.expect("never behind"))
    }

    pub(crate) fn deny_outside_post(&self, post: &crate::store::OutsidePost, body: Option<&str>, stop: impl Fn() -> bool) -> stoolap::Result<bool> {
        let Some(st) = self.lock_until(&self.state, stop) else { return Ok(false) };
        let about = About::of(&post.member, None, None);
        let denied = st.session.deny_outside_post(post.id, body.map(|body| (st.next_msg, body, &about)))?;
        if denied && let Some(body) = body {
            self.publish_locked(st, SYSTEM, crate::store::SENT, body, None, Some(&post.member), &about, false);
        }
        Ok(denied)
    }

    pub(crate) fn finish_outside_post(&self, id: i64, member: &str, body: Option<&str>, late: bool) -> stoolap::Result<()> {
        let st = self.lock();
        let about = About::of(member, None, None);
        if st.session.finish_outside_post(id, st.next_msg, body, &about)?
            && let Some(body) = body
        {
            self.publish_locked(st, SYSTEM, crate::store::SENT, body, None, late.then_some(member), &about, false);
        }
        Ok(())
    }

    /// Keeps the result of `person`'s `$` command, for the advisors or for
    /// every member: each reads it in its next read. It is no one's word, so
    /// it wakes no one, holds back no one's post and names no one.
    pub(crate) fn shell_result(&self, person: &str, body: &str, advisor: bool) -> stoolap::Result<()> {
        let step = if advisor { crate::store::SHELL_ADVISOR } else { crate::store::SHELL_ALL };
        let mut st = self.lock();
        st.session.post(st.next_msg, person, crate::store::SHELL, body, &About { step: Some(step.into()), ..About::default() })?;
        st.next_msg += 1;
        Ok(())
    }

    pub(crate) fn mcp_change(&self, change: crate::mcp::ToolChange) {
        let st = self.lock();
        match st.session.post_mcp_change(st.next_msg, &change) {
            Ok(true) => self.publish_locked(st, SYSTEM, crate::mcp::CHANGE_NOTICE, &change.body, None, None, &About::default(), false),
            Ok(false) => {}
            Err(e) => crate::log!("collab: could not keep an MCP change notice: {e}"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        seen: i64,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
    ) -> stoolap::Result<Option<i64>> {
        if kind == "plan" && st.cancelled_plan_turns.iter().any(|(name, _)| name == author) {
            return Err(stoolap::Error::internal(PLAN_TURN_CANCELLED));
        }
        let (re, tasks) = refs(body);
        if let Some(id) = st.report.posted_by(author, kind) {
            return Ok(Some(id));
        }
        if st.report.post_stopped(author, kind) {
            return Err(stoolap::Error::internal("the advisor report was stopped"));
        }
        // a message to @all asks each member: others' answers to it hold
        // back no one's, its asker's still do (a task from it is held back
        // too: the same work)
        if st.last_said > seen {
            // `said` is in id order
            let asker = re.and_then(|r| st.said.binary_search_by_key(&r, |m| m.id).ok()).map(|i| &st.said[i]).filter(|m| m.to_all).map(|m| m.by.as_str());
            if behind(&st, author, seen, re, asker, &tasks) {
                return Ok(None);
            }
        }
        self.insert_locked(st, author, kind, body, actor, wake, about).map(Some)
    }

    /// Inserts a message while holding the lock `st`, which it releases
    /// before waking anyone.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_locked(
        &self,
        mut st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
    ) -> stoolap::Result<i64> {
        let id = st.next_msg;
        let timed;
        let about = if matches!(about.step.as_deref(), Some("merge.ok" | "review.back")) {
            timed = About { recorded_at: Some(chrono::Utc::now()), ..about.clone() };
            &timed
        } else {
            about
        };
        let report = st.report.post_through(author, kind);
        if let Some((through, message_through)) = report {
            if !st.session.post_report(id, author, kind, body, through, message_through)? {
                return Err(stoolap::Error::internal("this advisor report is already complete"));
            }
            st.report.record_post(id);
        } else if kind == "plan" && about.step.is_some() {
            st.session.post_plan(id, author, body, about)?;
        } else if let Some(change) = open_questions::change(st.person.as_deref(), id, author, kind, body) {
            if st.session.post_with_question(id, author, kind, body, about, change)? {
                self.open_questions_version.fetch_add(1, Ordering::Release);
            }
        } else {
            st.session.post(id, author, kind, body, about)?;
        }
        self.publish_locked(st, author, kind, body, actor, wake, about, report.is_some());
        Ok(id)
    }

    /// Publishes a committed message, then wakes its recipients.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn publish_locked(
        &self,
        mut st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
        report: bool,
    ) {
        let listener = self.listener.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (woke, post) = self.published(&mut st, author, kind, body, actor, wake, about, report, listener.is_some());
        drop(st);
        if woke {
            self.wake.notify_all();
        }
        if let (Some(tx), Some(post)) = (listener, post) {
            let _ = tx.send(post);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn published(
        &self,
        st: &mut State,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
        report: bool,
        listening: bool,
    ) -> (bool, Option<Posted>) {
        let id = st.next_msg;
        st.next_msg += 1;
        if author == SYSTEM && kind == "leave" {
            self.quick_due.store(true, Ordering::Release);
        }
        if author == SYSTEM
            && matches!(kind, "task" | "done" | "review" | "check" | "merge" | "drop" | "leave")
            && !matches!(about.step.as_deref(), Some(crate::store::IDLE_TASK_WAKE | crate::store::IDLE_TASK_ADVISOR))
        {
            self.idle_tasks_due.store(true, Ordering::Release);
        }
        if listening && author == SYSTEM && kind == "task" && wake.is_some() {
            st.idle_tasks.pending_posts.push(id);
        }
        // /stop ends the old work, not the next request from the user.
        if matches!(kind, "say" | "ask") && st.person.as_deref() == Some(author) {
            st.idle_tasks.resume();
        }
        if let Some(said_by) = if author == SYSTEM { actor } else { Some(author) } {
            st.last_said = id;
            st.last_said_by.clear();
            st.last_said_by.push_str(said_by);
        }
        let mut woke = false;
        let mut mentions = Vec::new();
        // collab's own notices name members but are not addressed to them,
        // other than the one it wakes; a name quoted or in code is not addressed
        let directed = kind == "ask";
        let scan = if author == SYSTEM || report || directed { String::new() } else { unquoted(body) };
        let mut named = Vec::new();
        for_each_mention(&scan, |n| named.push(n.to_owned()));
        if report {
            named.extend(st.person.iter().cloned());
        }
        // the person's word that names no member is to everyone: it wakes
        // every wait, and the screen tells each (an @word that is no one's
        // name, as "@types/node", does not make it to no one)
        let to_all = named.iter().any(|n| n == "all");
        let person = author != SYSTEM && (kind == "say" || st.person.as_deref() == Some(author));
        if person && !directed && !named.iter().any(|n| addressed(st, n)) {
            named.push("all".to_owned());
        }
        let mut each = |name: &str| {
            if !mentions.iter().any(|m| m == name) {
                mentions.push(name.to_owned());
            }
            for s in st.agents.iter_mut() {
                if s.name != author && (name == "all" || s.name == name) {
                    s.mentioned = id;
                    woke = true;
                }
            }
        };
        for n in &named {
            each(n);
        }
        if let Some(name) = wake {
            each(name);
        }
        if st.last_said == id {
            let (re, mut tasks) = if crate::store::outside_numbers(kind) { (None, Vec::new()) } else { refs(body) };
            tasks.extend(about.task);
            let by = st.last_said_by.clone();
            if st.said.len() == SAID {
                st.said.pop_front();
            }
            st.said.push_back(Said { id, by, names: mentions.clone(), to_all, re, tasks });
        }
        (woke, listening.then(|| Posted { id, author: author.to_owned(), kind: kind.to_owned(), body: body.to_owned(), mentions, about: about.clone() }))
    }

    /// Whether someone other than `author` wrote last, after message `seen`.
    pub fn said_since(&self, author: &str, seen: i64) -> bool {
        let st = self.lock();
        st.last_said > seen && st.last_said_by != author
    }

    /// Whether one of `by` wrote after message `id` an answer to it (re) or
    /// a post that names `author`; past the last `SAID` messages, yes.
    pub fn answered(&self, id: i64, author: &str, by: &[&str]) -> bool {
        let st = self.lock();
        if st.said.len() == SAID && st.said.front().is_some_and(|m| m.id > id) {
            return true;
        }
        st.said.iter().any(|m| m.id > id && by.contains(&m.by.as_str()) && (m.re == Some(id) || m.names.iter().any(|n| n == author)))
    }

    /// Whether `body` addresses a member or @all, as a post's wake reads it:
    /// an @name quoted, in code or no member's addresses no one.
    pub fn addresses(&self, body: &str) -> bool {
        let scan = unquoted(body);
        let st = self.lock();
        let mut any = false;
        for_each_mention(&scan, |n| any |= addressed(&st, n));
        any
    }
}
