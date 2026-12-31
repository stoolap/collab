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

//! The group's messages and polls: posting them, and each read of the
//! history (news, pages, the inbox, standing decisions, notices).

use super::*;

/// A message from before: who, its kind, its text and when (UTC).
pub struct Recent {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub about: About,
}

pub(crate) struct InboxSearchPost<'a> {
    pub id: i64,
    pub author: &'a str,
    pub kind: &'a str,
    pub body: &'a str,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub task: Option<i64>,
    pub step: &'a str,
}

/// What a notice of collab's is about: its member (the one who claimed,
/// finished, reviewed, measured or asked, or whose branch it merged or
/// did not), its task and its commit, the step it tells of and the other
/// member it concerns. Empty for a member's post, and for a notice from
/// before collab stored it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct About {
    pub actor: Option<String>,
    pub task: Option<i64>,
    pub sha: Option<String>,
    /// What came of it, where a kind has more than one outcome: done.check
    /// (a check runs first), done.review (its reviewer is woken now),
    /// done.alone (approved as it is); check.pass (its reviewer is woken),
    /// check.carry (an approval carries over a rebase), check.alone
    /// (approved, as no one reviews it), check.fail (its task's state is
    /// as it was), check.back (a rebase's fail gives its task back to its
    /// owner); assign.busy (the user's /assign came in its member's turn);
    /// review.approve,
    /// review.back, review.hand (a review handed to another member);
    /// merge.ok, merge.fail; rebase.left (a rebase's move a stop cut, its
    /// worktree's files not moved); drop.drop, drop.give, drop.quick (an advisor
    /// gets the request), drop.reopen; restart.ask,
    /// restart.wait (whose turns it waits for), restart.failed (its build),
    /// restart.giveup (it waited too long).
    pub step: Option<String>,
    /// The other member: the reviewer a done or a check's pass wakes, the
    /// owner a review goes to, the member a review is handed to, the advisor
    /// a quick request goes to, or the former owner when the user drops or reopens a task.
    pub whom: Option<String>,
    /// For a live merge or review return, the same timestamp as messages.at.
    #[serde(skip)]
    pub recorded_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl About {
    /// The notice of `actor` on `task`, at `step`.
    pub fn of(actor: &str, task: Option<i64>, step: Option<&str>) -> About {
        About { actor: Some(actor.to_owned()), task, step: step.map(str::to_owned), ..About::default() }
    }
}

/// A message as stored.
pub struct Msg {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
}

/// A poll as stored: who opened it, its question, its options one per
/// line, and whether it is still open.
pub struct Poll {
    pub author: String,
    pub question: String,
    pub options: String,
    pub open: bool,
}

pub(crate) struct OpenPoll {
    pub id: i64,
    pub author: String,
    pub question: String,
    pub options: String,
    pub voters: Vec<String>,
}

impl Session {
    pub fn post(&self, id: i64, author: &str, kind: &str, body: &str, about: &About) -> Result<()> {
        let About { actor, task, sha, step, whom, recorded_at } = about;
        if let Some(at) = recorded_at {
            self.db.execute(
                "INSERT INTO messages (id, author, kind, body, actor, task, sha, step, whom, at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                (id, author, kind, body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref(), *at),
            )?;
        } else {
            self.insert_msg.execute((id, author, kind, body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        }
        Ok(())
    }

    pub(crate) fn post_plan(&self, id: i64, author: &str, body: &str, about: &About) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute(
            "UPDATE messages SET step = $1 WHERE step IN ('plan.review', 'plan.user', 'plan.member', 'plan.back') AND kind = 'plan' AND author = $2",
            (format!("plan.replaced:{id}"), author),
        )?;
        let About { actor, task, sha, step, whom, .. } = about;
        self.insert_msg.execute_in(&mut tx, (id, author, "plan", body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        tx.commit()
    }

    /// Removes `author`'s message `id`: a post taken back before it reached
    /// the members it waited for.
    pub fn unpost(&self, id: i64, author: &str) -> Result<()> {
        self.delete_msg.execute((id, author))?;
        Ok(())
    }

    /// The last `limit` messages, oldest first, but for joins and leaves
    /// (every restart has its own) and the results of `$` commands: author,
    /// kind, body and when it was posted.
    pub fn recent(&self, limit: i64, out: &mut Vec<Recent>) -> Result<()> {
        let mut rows = self.recent_msgs.query((limit,))?;
        while rows.advance() {
            out.push(recent(rows.current_row()));
        }
        out.reverse();
        rows.error().map_or(Ok(()), Err)
    }

    /// Stored post links, oldest first. Only the primary key bounds the read
    /// so the store can use its ordered keyset path.
    pub(crate) fn inbox_links(&self, mut after: i64, mut each: impl FnMut(i64, &str, &str, &str) -> bool) -> Result<()> {
        const PAGE: i64 = 2048;
        let select = self.db.prepare("SELECT id, author, kind, body FROM messages WHERE id > $1 ORDER BY id LIMIT $2")?;
        loop {
            let mut rows = select.query((after, PAGE))?;
            let mut count = 0;
            while rows.advance() {
                let r = rows.current_row();
                after = int(r, 0);
                if text(r, 2) != SHELL && !each(after, text(r, 1), text(r, 2), text(r, 3)) {
                    return Ok(());
                }
                count += 1;
            }
            if let Some(error) = rows.error() {
                return Err(error);
            }
            if count < PAGE {
                return Ok(());
            }
        }
    }

    /// One bounded page for a search that releases the session between pages.
    pub(crate) fn inbox_search_page(&self, after: i64, through: i64, mut each: impl FnMut(InboxSearchPost<'_>) -> bool) -> Result<Option<i64>> {
        const PAGE: i64 = 2048;
        // Keep one SQL bound so the engine can use its ordered keyset path.
        let mut rows = self.db.query("SELECT id, author, kind, body, at, task, step FROM messages WHERE id > $1 ORDER BY id LIMIT $2", (after, PAGE))?;
        let (mut last, mut count) = (after, 0);
        while rows.advance() {
            let r = rows.current_row();
            last = int(r, 0);
            if last > through {
                return Ok(None);
            }
            count += 1;
            if text(r, 2) == SHELL {
                continue;
            }
            if !each(InboxSearchPost {
                id: last,
                author: text(r, 1),
                kind: text(r, 2),
                body: text(r, 3),
                at: r.get(4).and_then(Value::as_timestamp),
                task: r.get(5).and_then(Value::as_int64),
                step: text(r, 6),
            }) {
                return Ok(None);
            }
        }
        rows.error().map_or(Ok((count == PAGE && last < through).then_some(last)), Err)
    }

    /// Loads the full posts selected by the inbox's link pass.
    pub(crate) fn inbox_posts(&self, ids: &[i64], mut each: impl FnMut(Recent) -> bool) -> Result<()> {
        for ids in ids.chunks(256) {
            use std::fmt::Write as _;
            let mut sql = String::from("SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE id IN (0");
            for id in ids {
                let _ = write!(sql, ",{id}");
            }
            sql.push_str(") ORDER BY id");
            let mut rows = self.db.query(&sql, ())?;
            while rows.advance() {
                if !each(recent(rows.current_row())) {
                    return Ok(());
                }
            }
            if let Some(error) = rows.error() {
                return Err(error);
            }
        }
        Ok(())
    }

    /// The messages that wait for `person`'s decision, oldest first: a plan
    /// for their approval, the last done notice of a task only they review,
    /// and a question a task waits on. Read once at a start. A plan waits
    /// as `plan` reads it: one its author's later plan follows does not.
    pub fn waiting_for(&self, person: &str, out: &mut Vec<Recent>) -> Result<()> {
        let mut rows = self.db.query(
            "SELECT id, author, kind, body, at, actor, task, sha, step, whom FROM messages WHERE (kind = 'plan' AND step = 'plan.user') \
             OR id IN (SELECT question FROM task_waits WHERE question IS NOT NULL) \
             OR id IN (SELECT MAX(m.id) FROM messages m JOIN tasks t ON t.id = m.task WHERE m.kind = 'done' AND t.status = 'review' AND t.reviewer = $1 GROUP BY m.task) \
             ORDER BY id",
            (person,),
        )?;
        let mut found = Vec::new();
        while rows.advance() {
            found.push(recent(rows.current_row()));
        }
        rows.error().map_or(Ok(()), Err)?;
        drop(rows);
        for m in found {
            if m.kind != "plan" || self.plan_step(m.id)? == Some(PlanStep::User) {
                out.push(m);
            }
        }
        Ok(())
    }

    /// Keeps message `id` as a standing decision, or no longer if it was:
    /// whether it is kept now; None when there is no such message.
    pub fn toggle_kept(&self, id: i64) -> Result<Option<bool>> {
        let mut rows = self.kept_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let kept = !rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false);
        drop(rows);
        self.set_kept.execute((id, kept))?;
        Ok(Some(kept))
    }

    /// The messages kept as standing decisions, oldest first.
    pub fn kept(&self, out: &mut Vec<Msg>) -> Result<()> {
        let mut rows = self.kept.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Msg { id: int(r, 0), author: text(r, 1).to_owned(), kind: text(r, 2).to_owned(), body: text(r, 3).to_owned() });
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The last `limit` pull requests members opened, newest first: the
    /// "@x opened PR #N: url" notice, when it was said and what it is about.
    pub fn prs(&self, limit: i64, out: &mut Vec<(String, Option<chrono::DateTime<chrono::Utc>>, About)>) -> Result<()> {
        let mut rows = self.prs.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), r.get(1).and_then(Value::as_timestamp), about(r, 2)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The last `limit` merges into the main checkout's branch, newest
    /// first: "merged collab/x into master (a..b): …" and what it is about.
    pub fn merges(&self, limit: i64, out: &mut Vec<(String, About)>) -> Result<()> {
        let mut rows = self.merges.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), about(r, 1)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// collab's last `limit` notices of a task's way to the main checkout
    /// (claim, done, check, review, merge, drop), oldest first: kind, body,
    /// when, in ms since the epoch, and what it is about.
    pub fn flow(&self, limit: i64, out: &mut Vec<(String, String, i64, About)>) -> Result<()> {
        let mut rows = self.flow.query((limit,))?;
        while rows.advance() {
            let r = rows.current_row();
            let at = r.get(2).and_then(Value::as_timestamp).map_or(0, |t| t.timestamp_millis());
            out.push((text(r, 0).to_owned(), text(r, 1).to_owned(), at, about(r, 3)));
        }
        out.reverse();
        rows.error().map_or(Ok(()), Err)
    }

    pub fn add_poll(&self, id: i64, author: &str, question: &str, options: &str) -> Result<()> {
        self.poll_add.execute((id, author, question, options))?;
        Ok(())
    }

    pub fn poll(&self, id: i64) -> Result<Option<Poll>> {
        let mut rows = self.poll_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some(Poll { author: text(r, 0).to_owned(), question: text(r, 1).to_owned(), options: text(r, 2).to_owned(), open: text(r, 3) == "open" }))
    }

    /// Closes poll `id`; false when it was not open.
    pub fn close_poll(&self, id: i64) -> Result<bool> {
        Ok(self.poll_close.execute((id,))? == 1)
    }

    pub fn add_vote(&self, poll: i64, voter: &str, choice: i64, reason: &str) -> Result<()> {
        self.vote_add.execute((poll, voter, choice, reason))?;
        Ok(())
    }

    /// Poll `id`'s votes, in the order given: voter, choice, reason.
    pub fn votes(&self, id: i64, out: &mut Vec<(String, usize, String)>) -> Result<()> {
        let mut rows = self.votes.query((id,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), int(r, 1) as usize, text(r, 2).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// All open polls and the names of those who voted, in one query.
    pub(crate) fn poll_cards(&self) -> Result<Vec<OpenPoll>> {
        let mut open = Vec::new();
        let mut rows = self.poll_cards.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            let id = int(r, 0);
            if open.last().is_none_or(|p: &OpenPoll| p.id != id) {
                open.push(OpenPoll { id, author: text(r, 1).to_owned(), question: text(r, 2).to_owned(), options: text(r, 3).to_owned(), voters: Vec::new() });
            }
            if let Some(voter) = r.get(4).and_then(Value::as_str)
                && let Some(p) = open.last_mut()
            {
                p.voters.push(voter.to_owned());
            }
        }
        rows.error().map_or(Ok(open), Err)
    }

    /// Gives `each` the messages after `since` (id, author, kind, body, idle-task recipient, replacement plan), at
    /// most `limit`: `wake` names the member whose wake carries them, and a
    /// `SHELL` message for the advisors goes to an `advisor` alone. Returns
    /// the last id read and how many were read.
    pub(crate) fn news_since(
        &self,
        since: i64,
        limit: i64,
        wake: Option<&str>,
        advisor: bool,
        mut each: impl FnMut(i64, &str, &str, &str, Option<&str>, Option<i64>),
    ) -> Result<(i64, i64)> {
        let mut rows = self.news_msgs.query((since, limit))?;
        let (mut last, mut n) = (since, 0);
        while rows.advance() {
            let r = rows.current_row();
            last = int(r, 0);
            n += 1;
            // A targeted answer goes in its own tracked wake, not in an
            // unrelated turn's automatic digest or a later automatic retry.
            let step = text(r, 4);
            if wake.is_some_and(|name| step == questions::ANSWER && text(r, 5) == name) {
                continue;
            }
            if !advisor && step == SHELL_ADVISOR {
                continue;
            }
            let whom = matches!(step, IDLE_TASK_WAKE | IDLE_TASK_ADVISOR).then(|| text(r, 5)).filter(|name| !name.is_empty());
            let kind = text(r, 2);
            let replacement = if kind == "plan" { step.strip_prefix("plan.replaced:").and_then(|id| id.parse().ok()) } else { None };
            each(last, text(r, 1), kind, text(r, 3), whom, replacement);
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        Ok((last, n))
    }

    /// Appends the first `limit` messages after `since`, oldest first, to `out`.
    pub fn messages_after(&self, since: i64, limit: i64, out: &mut Vec<Msg>) -> Result<()> {
        msgs(self.read_msgs.query((since, limit))?, out)
    }

    /// How many messages the group has, from Stoolap's row count.
    pub fn message_count(&self) -> Result<i64> {
        self.db.query_one("SELECT COUNT(*) FROM messages", ())
    }

    /// Appends the last `limit` messages before `before`, oldest first, to `out`.
    pub fn messages_before(&self, before: i64, limit: i64, out: &mut Vec<Msg>) -> Result<()> {
        let rows = self.older_msgs.query((before, limit))?;
        let start = out.len();
        msgs(rows, out)?;
        out[start..].reverse();
        Ok(())
    }

    /// Writes the last `limit` messages, the same as `messages_before` gives,
    /// oldest first, each as a line of JSON with its time and its task.
    pub fn messages_json(&self, limit: i64, out: &mut String) -> Result<()> {
        #[derive(serde::Serialize)]
        struct Line<'a> {
            id: i64,
            author: &'a str,
            kind: &'a str,
            at: Option<String>,
            task: Option<i64>,
            body: &'a str,
        }
        let mut rows = self.db.query("SELECT id, author, kind, body, at, task FROM messages ORDER BY id DESC LIMIT $1", (limit,))?;
        let mut lines = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let at = r.get(4).and_then(Value::as_timestamp).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            let line = Line { id: int(r, 0), author: text(r, 1), kind: text(r, 2), at, task: r.get(5).and_then(Value::as_int64), body: text(r, 3) };
            lines.push(serde_json::to_string(&line).expect("strings and numbers are always JSON"));
        }
        rows.error().map_or(Ok(()), Err)?;
        for line in lines.iter().rev() {
            out.push_str(line);
            out.push('\n');
        }
        Ok(())
    }
}

/// A row of id, author, kind, body, at and the About columns.
fn recent(r: &Row) -> Recent {
    Recent {
        id: int(r, 0),
        author: text(r, 1).to_owned(),
        kind: text(r, 2).to_owned(),
        body: text(r, 3).to_owned(),
        at: r.get(4).and_then(Value::as_timestamp),
        about: about(r, 5),
    }
}

/// The actor, task, sha, step and whom columns from `i` on.
fn about(r: &Row, i: usize) -> About {
    let text = |at: usize| r.get(at).and_then(Value::as_str).map(str::to_owned);
    About { actor: text(i), task: r.get(i + 1).and_then(Value::as_int64), sha: text(i + 2), step: text(i + 3), whom: text(i + 4), recorded_at: None }
}

fn msgs(mut rows: Rows, out: &mut Vec<Msg>) -> Result<()> {
    while rows.advance() {
        let r = rows.current_row();
        out.push(Msg { id: int(r, 0), author: text(r, 1).to_owned(), kind: text(r, 2).to_owned(), body: text(r, 3).to_owned() });
    }
    rows.error().map_or(Ok(()), Err)
}
