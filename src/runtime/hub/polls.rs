use std::fmt::Write;
use std::sync::MutexGuard;

use super::{About, Hub, NONE, SYSTEM, State, voters};
use crate::store::{OpenPoll, Poll};

/// Who a poll waits on: the members, and the person collab runs them for.
pub(super) fn poll_voters(st: &State) -> Vec<String> {
    let mut v = voters(st);
    v.extend(st.person.clone());
    v
}

impl Hub {
    /// Closes the open polls every member has voted on: one whose last
    /// voter-to-be left is not kept waiting for it.
    pub(super) fn settle_polls(&self) -> stoolap::Result<()> {
        let open: Vec<i64> = self.lock().open_polls.iter().map(|p| p.id).collect();
        for id in open {
            let st = self.lock();
            let Some(poll) = st.session.poll(id)?.filter(|p| p.open) else { continue };
            let mut votes = Vec::new();
            st.session.votes(id, &mut votes)?;
            let voters = poll_voters(&st);
            if !voters.is_empty() && voters.iter().all(|m| votes.iter().any(|(v, ..)| v == m)) {
                self.close_locked(st, id, &poll, &votes)?;
            }
        }
        Ok(())
    }

    /// Opens a poll by `author` and wakes everyone: refused (`None`) like
    /// `add_task` when someone else wrote after message `seen`. `body` is
    /// scratch space for its message. Its last option is always `NONE`,
    /// added if the author did not give it.
    pub fn open_poll(&self, author: &str, question: &str, options: &[&str], seen: i64, body: &mut String) -> stoolap::Result<Option<i64>> {
        let mut st = self.lock();
        if st.last_said > seen && st.last_said_by != author {
            return Ok(None);
        }
        st.board_ok = false;
        let id = st.next_poll;
        let mut options: Vec<&str> = options.iter().copied().filter(|o| !o.eq_ignore_ascii_case(NONE)).collect();
        options.push(NONE);
        let lines = options.join("\n");
        st.session.add_poll(id, author, question, &lines)?;
        st.open_polls.push(OpenPoll { id, author: author.to_owned(), question: question.to_owned(), options: lines, voters: Vec::new() });
        st.next_poll += 1;
        body.clear();
        let _ = write!(body, "@all poll {id}: {question}");
        for (n, o) in options.iter().enumerate() {
            let _ = write!(body, "\n{}. {o}", n + 1);
        }
        let _ = write!(body, "\nVote with vote({id}, option, reason). Votes stay hidden until everyone has voted or @{author} closes it.");
        self.insert_locked(st, author, "poll", body, None, None, &About::default())?;
        Ok(Some(id))
    }

    /// Poll `id`'s options, appended to `out`, when it is open and `voter`
    /// has not voted on it; false otherwise. Reads only: the board stays
    /// cached.
    pub fn ballot(&self, id: i64, voter: &str, out: &mut Vec<String>) -> stoolap::Result<bool> {
        let st = self.lock();
        let Some(poll) = st.open_polls.iter().find(|p| p.id == id) else { return Ok(false) };
        if poll.voters.iter().any(|v| v == voter) {
            return Ok(false);
        }
        out.extend(poll.options.lines().map(str::to_owned));
        Ok(true)
    }

    /// Run `f` on the open polls, oldest first, under the hub's lock.
    pub(crate) fn with_open_polls<T>(&self, f: impl FnOnce(&[OpenPoll]) -> T) -> T {
        f(&self.lock().open_polls)
    }

    pub(crate) fn open_poll_author(&self, id: i64) -> Option<String> {
        self.lock().open_polls.iter().find(|p| p.id == id).map(|p| p.author.clone())
    }

    /// `voter`'s vote on poll `id`: `choice` is an option's number or its
    /// text. Says in `out` what happened; false when refused. The vote
    /// that completes the members' closes the poll.
    pub fn vote(&self, id: i64, voter: &str, choice: &str, reason: &str, out: &mut String) -> stoolap::Result<bool> {
        let mut st = self.lock();
        let Some(poll) = st.session.poll(id)? else {
            let _ = write!(out, "there is no poll {id}");
            return Ok(false);
        };
        if !poll.open {
            let _ = write!(out, "poll {id} is closed");
            return Ok(false);
        }
        let options: Vec<&str> = poll.options.lines().collect();
        let picked = match choice.trim().parse::<usize>() {
            Ok(n) if (1..=options.len()).contains(&n) => Some(n - 1),
            _ => options.iter().position(|o| o.eq_ignore_ascii_case(choice.trim())),
        };
        let Some(picked) = picked else {
            let _ = write!(out, "poll {id} has no option {choice:?}; its options:");
            for (n, o) in options.iter().enumerate() {
                let _ = write!(out, " {}. {o}", n + 1);
            }
            return Ok(false);
        };
        if options[picked] == NONE && reason.trim().is_empty() {
            let _ = write!(out, "{NONE} on poll {id} needs a why: say why none fits");
            return Ok(false);
        }
        let mut votes = Vec::new();
        st.session.votes(id, &mut votes)?;
        if votes.iter().any(|(v, ..)| v == voter) {
            let _ = write!(out, "you voted on poll {id} already");
            return Ok(false);
        }
        st.session.add_vote(id, voter, picked as i64, reason)?;
        if let Some(poll) = st.open_polls.iter_mut().find(|p| p.id == id) {
            poll.voters.push(voter.to_owned());
        }
        st.board_ok = false;
        votes.push((voter.to_owned(), picked, reason.to_owned()));
        let voters = poll_voters(&st);
        let voted = voters.iter().filter(|m| votes.iter().any(|(v, ..)| v == *m)).count();
        let _ = write!(out, "voted on poll {id} ({voted} of {} voters)", voters.len());
        if voted == voters.len() {
            out.push_str("; that was the last vote: the poll is closed");
            self.close_locked(st, id, &poll, &votes)?;
        } else {
            out.push_str("; the votes show when it closes");
        }
        Ok(true)
    }

    /// Closes poll `id` before every member voted: its author does, or
    /// the person (`any`). Says in `out` what happened.
    pub fn close_poll(&self, id: i64, who: &str, any: bool, out: &mut String) -> stoolap::Result<bool> {
        let st = self.lock();
        let Some(poll) = st.session.poll(id)? else {
            let _ = write!(out, "there is no poll {id}");
            return Ok(false);
        };
        if !poll.open {
            let _ = write!(out, "poll {id} is closed");
            return Ok(false);
        }
        if !any && poll.author != who {
            let _ = write!(out, "poll {id} is @{}'s: only its author closes it", poll.author);
            return Ok(false);
        }
        let mut votes = Vec::new();
        st.session.votes(id, &mut votes)?;
        let _ = write!(out, "closed poll {id}");
        self.close_locked(st, id, &poll, &votes)?;
        Ok(true)
    }

    /// Closes a poll and posts its result, each option with its votes and
    /// their reasons; wakes its author.
    fn close_locked(&self, mut st: MutexGuard<'_, State>, id: i64, poll: &Poll, votes: &[(String, usize, String)]) -> stoolap::Result<()> {
        st.session.close_poll(id)?;
        st.open_polls.retain(|p| p.id != id);
        st.board_ok = false;
        let mut body = format!("poll {id} closed: {}", poll.question);
        for (n, o) in poll.options.lines().enumerate() {
            let mine: Vec<&(String, usize, String)> = votes.iter().filter(|(_, c, _)| *c == n).collect();
            let _ = write!(body, "\n- {o}: {}", mine.len());
            for (v, _, why) in mine {
                // the person may vote from tern with no why
                let _ = if why.is_empty() { write!(body, "\n  @{v}") } else { write!(body, "\n  @{v}: {why}") };
            }
        }
        self.insert_locked(st, SYSTEM, "poll", &body, None, Some(&poll.author), &About::default())?;
        Ok(())
    }
}
