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

//! The person's messages in tern: the toast, the inbox, conversations and
//! threads, and the copy and context pickers.

use super::super::startup::{notice_chars, notice_line, prose_lines};
use super::*;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum InboxState {
    Approval,
    Review,
    Answer,
    Failed,
}

pub(crate) struct InboxRow<'a> {
    pub(crate) entry: usize,
    pub(super) name: &'a str,
    kind: &'a str,
    count: usize,
    pub(crate) first: String,
    pub(crate) unread: bool,
    pub(crate) age: Option<String>,
    state: Option<InboxState>,
}

impl InboxRow<'_> {
    pub(crate) fn label(&self) -> String {
        let mut label = if self.kind.is_empty() { format!("@{}", self.name) } else { format!("@{} · {}", self.name, self.kind) };
        if self.count > 1 {
            use std::fmt::Write;
            let _ = write!(label, " · {} messages", self.count);
        }
        label
    }

    pub(crate) fn waits(&self) -> Option<&'static str> {
        match self.state? {
            InboxState::Approval => Some("needs approval"),
            InboxState::Review => Some("needs review"),
            InboxState::Answer => Some("needs answer"),
            InboxState::Failed => None,
        }
    }

    pub(super) fn web_props<'a>(&'a self, time: &'a str) -> impl serde::Serialize + 'a {
        #[derive(serde::Serialize)]
        struct Props<'a> {
            name: &'a str,
            kind: &'a str,
            count: usize,
            time: &'a str,
            unread: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            state: Option<InboxState>,
        }
        Props { name: self.name, kind: self.kind, count: self.count, time, unread: self.unread, state: self.state }
    }
}

/// My messages' picked row of `len`: the last one when the list shrank
/// under the pick, so the mark and Enter fall on the same row.
pub(crate) fn picked(scroll: u16, len: usize) -> usize {
    (scroll as usize).min(len.saturating_sub(1))
}

/// The toast's glimpse of a message: its first line that says something.
/// A reply's is the first plain text line after its head, past table rows
/// and code; empty when it has none.
pub(super) fn preview_line(body: &str) -> &str {
    let Some((_, _, reply)) = text::reply_parts(body) else {
        return body.lines().map(str::trim_start).map(notice_line).find(|s| !s.is_empty()).unwrap_or_default();
    };
    prose_lines(reply).map(notice_line).find(|l| !l.is_empty() && !l.starts_with('|')).unwrap_or_default()
}

#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum NoticeSignal<'a> {
    Message {
        member: &'a str,
        #[serde(rename = "postKind", skip_serializing_if = "str::is_empty")]
        post_kind: &'a str,
    },
    Task {
        task: i64,
        event: &'static str,
        member: &'a str,
    },
    Copy,
}

impl App {
    pub(in crate::app) fn unseen_failures(&self) -> impl Iterator<Item = (usize, usize, &'static str)> + Clone + '_ {
        self.surface.unseen_failures.iter().filter_map(|(&member, &(entry, why))| {
            let a = &self.agents[member];
            (!a.removed && a.since.is_none()).then_some((member, entry, why))
        })
    }

    /// The toast: the newest message for the person, who wrote and its
    /// first line; else the latest notice that moved the work (merged,
    /// approved, sent back), who did what and the task's title. Its entry,
    /// head, line under it, tone ("info", "success" or "error") and whether
    /// it is a message, which Open opens.
    pub(super) fn toast(&self) -> Option<(usize, String, String, &'static str, bool)> {
        let news = self
            .tern_drawn(false)
            .find(|&i| self.entries[i].kind == Kind::Notice && matches!(loud(&self.entries[i]), Some(ui::Token::Success | ui::Token::Warning)));
        // a message for the person, newer than the news
        if let Some(i) = self.unread.iter().copied().max().filter(|&m| news.is_none_or(|n| m > n)) {
            let e = &self.entries[i];
            let (_, body) = e.post_kind();
            let line = preview_line(body);
            let mut preview = String::with_capacity(line.len());
            preview.extend(notice_chars(line));
            return Some((i, format!("@{} wrote to you", e.who), preview, "info", true));
        }
        let i = news?;
        let e = &self.entries[i];
        // its head: who did what; the task's title under it, not the note
        let (head, title, _) = notice_parts(&e.text);
        // tern's toast has no warning tone: error is the one with the warn icon
        let tone = if loud(e) == Some(ui::Token::Success) { "success" } else { "error" };
        Some((i, head.to_owned(), title.to_owned(), tone, false))
    }

    pub(super) fn web_notices(&self, limit: usize) -> impl Iterator<Item = Node<Msg>> + '_ {
        let start = self.entries.partition_point(|e| e.serial < self.surface.web_notices_from.get());
        let open = self.can_open();
        self.entries[start..]
            .iter()
            .enumerate()
            .rev()
            .take(SHOWN)
            .filter_map(move |(i, e)| {
                let key = || format!("toast{}", e.serial);
                let toast = || ui::node("toast").key(key()).prop("time", self.surface.clock(&e.at));
                if matches!(e.kind, Kind::Post { to_me: true }) && self.unread.contains(&(start + i)) {
                    let (post_kind, body) = e.post_kind();
                    let preview: String = notice_chars(preview_line(body)).collect();
                    let mut node = toast()
                        .prop("text", format!("@{} wrote to you", e.who))
                        .prop("sub", preview)
                        .prop("tone", "info")
                        .prop("signal", NoticeSignal::Message { member: &e.who, post_kind })
                        .child(self.member_avatar(&e.who).key("avatar"));
                    if open {
                        node = node.prop("action", "open").prop("label", "Open").on_action("open", Msg::Entry(e.serial, EntryAction::Open));
                    }
                    return Some((e.serial, node));
                }
                if e.kind != Kind::Notice || e.inbox_only {
                    return None;
                }
                let (event, tone) = match e.about.step.as_deref() {
                    Some("done.check" | "done.review" | "done.alone") => (Some("finished"), "success"),
                    Some("review.approve") => (Some("approved"), "success"),
                    Some("merge.ok") => (Some("merged"), "success"),
                    Some("review.back" | "check.back") => (Some("sent back"), "error"),
                    _ => match web_notice_tone(e) {
                        Some(ui::Token::Success) => (None, "success"),
                        Some(ui::Token::Warning) => (None, "error"),
                        _ => return None,
                    },
                };
                let (head, title, note) = notice_parts(&e.text);
                let mut node = toast().prop("text", head).prop("tone", tone);
                if let (Some(event), Some(task), Some(member)) =
                    (event, e.about.task, e.about.whom.as_deref().filter(|_| e.topic == "review").or(e.about.actor.as_deref()))
                {
                    // A done's note can be in parentheses without a following colon.
                    let preview = if title.is_empty() {
                        e.text[head.len()..]
                            .strip_prefix(" ")
                            .filter(|rest| rest.starts_with('('))
                            .and_then(|rest| text::closing(rest).map(|end| &rest[1..end]))
                            .unwrap_or(note)
                            .lines()
                            .find(|line| !line.trim().is_empty())
                            .unwrap_or(head)
                    } else {
                        title
                    };
                    node = node.prop("signal", NoticeSignal::Task { task, event, member }).prop("sub", preview);
                } else {
                    node = node.prop("sub", title);
                }
                Some((e.serial, node))
            })
            .take(limit)
            .enumerate()
            .map(move |(count, (serial, node))| {
                // Reading a newer message frees its slot, not a reason to replay an older notice.
                if count + 1 == limit {
                    self.surface.web_notices_from.set(serial);
                }
                node
            })
    }

    pub(crate) fn inbox(&self) -> Vec<(usize, String, String, bool, Option<&'static str>)> {
        self.inbox_rows()
            .into_iter()
            .map(|r| {
                let waits = r.waits();
                (r.entry, r.label(), r.first, r.unread, waits)
            })
            .collect()
    }

    /// Rows that wait for a decision come first, newest first, until the
    /// person decides. The other rows follow, newest first.
    pub(crate) fn inbox_rows(&self) -> Vec<InboxRow<'_>> {
        let me = format!("@{}", self.opts.human);
        let roots = self.threads();
        let root = |j: usize| roots[j].unwrap_or(j);
        let mut seen = std::collections::HashSet::new();
        let mut threads = std::collections::HashMap::<_, (usize, bool)>::new();
        let unread = |j: usize| self.unread.contains(&j) || self.inbox_history.unread.contains(&self.entries[j].post);
        for (j, root) in roots.iter().enumerate().filter_map(|(j, root)| Some((j, (*root)?))) {
            let stats = threads.entry(root).or_default();
            stats.0 += 1;
            stats.1 |= unread(j);
        }
        let mut now = None;
        let mut row = |i: usize, state: Option<InboxState>| {
            let e = &self.entries[i];
            let open = self.open_question(e.post);
            let age = open.map(|q| {
                let secs = (*now.get_or_insert_with(chrono::Utc::now) - q.at).num_seconds();
                text::short_age(secs)
            });
            let (count, unread) = threads.get(&root(i)).copied().unwrap_or_else(|| (1, unread(i)));
            let (kind, body) = e.post_kind();
            let first = text::unheaded(body).lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
            // all of them are to the person: its name leading one says nothing
            let first = first.strip_prefix(&me).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
            // plain text: no markdown marks in a one-line glimpse
            InboxRow {
                entry: i,
                name: open.map_or(e.who.as_str(), |q| q.asker.as_str()),
                kind,
                count,
                first: first.replace(['*', '`'], ""),
                unread,
                age,
                state,
            }
        };
        // the board is the hub's copy, read again only after a change
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let asked: std::collections::HashSet<i64> =
            board.lines().filter_map(board_item).filter_map(|(_, _, title)| super::super::task_wait_question(title)).collect();
        let waits = |i: usize| {
            let e = &self.entries[i];
            if self.plan_waiting(i) {
                Some(InboxState::Approval)
            } else if self.review_for_me(e) {
                Some(InboxState::Review)
            } else {
                (self.open_question(e.post).is_some() || (e.post > 0 && asked.contains(&e.post))).then_some(InboxState::Answer)
            }
        };
        let eligible = (0..self.entries.len()).rev().filter(|&i| !self.open_question_from_departed_member(self.entries[i].post));
        let mut waiting: Vec<_> = eligible.clone().filter_map(|i| Some((i, waits(i)?))).collect();
        // a post brought back after a restart comes last in the stream
        waiting.sort_by_key(|&(i, _)| std::cmp::Reverse(self.entries[i].post));
        let mut rows: Vec<_> = waiting
            .into_iter()
            .filter(|&(i, _)| self.open_question(self.entries[i].post).is_some() || seen.insert(root(i)))
            .map(|(i, waits)| row(i, Some(waits)))
            .collect();
        seen.extend(rows.iter().map(|r| root(r.entry)));
        let mut failed: Vec<_> = self.unseen_failures().collect();
        failed.sort_unstable_by_key(|&(_, i, _)| std::cmp::Reverse(i));
        let failed = failed.into_iter().map(|(member, i, why)| InboxRow {
            entry: i,
            name: &self.agents[member].name,
            kind: "turn failed",
            count: 1,
            first: why.to_owned(),
            unread: true,
            age: None,
            state: Some(InboxState::Failed),
        });
        rows.extend(failed);
        let mut more: Vec<_> = eligible.filter(|&i| self.entries[i].kind == (Kind::Post { to_me: true }) || self.review_for_me(&self.entries[i])).collect();
        more.sort_by_key(|&i| std::cmp::Reverse(self.entries[i].post));
        rows.extend(more.into_iter().filter(|&i| seen.insert(root(i))).take(MEMBER_SHOWN.saturating_sub(rows.len())).map(|i| row(i, None)));
        rows
    }

    /// Which stored posts the displayed conversations contain, for restart.
    pub(in crate::app) fn inbox_post_ids(&self) -> std::collections::HashSet<i64> {
        let roots = self.threads();
        let shown: std::collections::HashSet<_> = self.inbox().iter().map(|row| roots[row.0].unwrap_or(row.0)).collect();
        (0..roots.len()).filter(|&i| shown.contains(&roots[i].unwrap_or(i))).map(|i| self.entries[i].post).collect()
    }

    pub(crate) fn inbox_unread_count(&self) -> usize {
        self.unread.len() + self.inbox_history.unread.len()
    }

    /// The conversation of entry `i` as My messages shows it, oldest first:
    /// each post, its time and kind, and its body as written, without whom
    /// it reached or a reply's head.
    pub(crate) fn conversation(&self, i: usize) -> Vec<(usize, String, String)> {
        self.thread(i)
            .into_iter()
            .map(|j| {
                let e = &self.entries[j];
                let (kind, _) = e.post_kind();
                let at = self.surface.clock(&e.at);
                let time = if kind.is_empty() { at } else { format!("{at} · {kind}") };
                // the post as written, without its "[kind] "; the
                // person's own is kept unmasked, to take back
                let body = if e.kind == Kind::Mine { super::super::secrets::mask(&e.detail) } else { e.detail.clone() };
                // a reply's head, `@bob re #12 ("…"): `, the person's or
                // a member's, says what the conversation shows already
                (j, time, text::unheaded(&body).to_owned())
            })
            .collect()
    }

    /// A row's click in My messages: its post whole in the sheet, and it
    /// counts as read; none goes back to the list.
    pub(crate) fn read(&mut self, i: Option<usize>) {
        self.surface.task_wait_reply = None;
        if let Some(i) = i {
            if let Some(member) = self.entries.get(i).and_then(|e| e.agent)
                && self.surface.unseen_failures.get(&member).is_some_and(|&(entry, _)| entry == i)
            {
                self.surface.unseen_failures.remove(&member);
            }
            // the whole conversation shows, so all of it is read
            let thread = self.thread(i);
            let post = self.entries[i].post;
            if self.open_question(post).is_some() {
                self.surface.task_wait_reply = Some(post);
            } else if let Ok(waiting) = self.hub.read(crate::store::Session::waiting_questions) {
                if waiting.contains(&post) {
                    self.surface.task_wait_reply = Some(post);
                } else {
                    self.surface.task_wait_reply = thread.iter().rev().map(|&j| self.entries[j].post).find(|post| waiting.contains(post));
                }
            }
            let first = self.unread.iter().copied().filter(|u| thread.contains(u)).min();
            self.unread.retain(|u| !thread.contains(u));
            let mut was_unread = first.is_some();
            if self.reply_index().is_some() {
                self.news.reveal = Some((self.surface.browser, self.entries[first.unwrap_or(i)].serial));
            }
            for j in &thread {
                was_unread |= self.inbox_history.unread.remove(&self.entries[*j].post);
            }
            // Tern's middle window waits for the reply, not the first look;
            // another conversation opened, or this one left, lets it go
            let kept = self.holding().is_some_and(|r| thread.contains(&r));
            self.surface.held = (self.tern && (kept || was_unread)).then(|| self.entries[i].serial);
            self.news.read_in_tern = self.news.read_in_tern.filter(|_| kept);
        }
        // a draft in the composer waits aside while a post is answered
        match (self.reading, i) {
            (None, Some(_)) => self.surface.draft = Some(self.input.take()),
            (Some(_), None) => self.left_post(),
            _ => {}
        }
        // a conversation opened reads from its newest line; left, its row
        // on the list is the one picked
        let row = match (self.reading, i) {
            (Some(r), None) => {
                let thread = self.thread(r);
                let rows = self.inbox();
                rows.iter().position(|row| row.0 == r).or_else(|| rows.iter().position(|row| thread.contains(&row.0))).unwrap_or(0) as u16
            }
            _ => 0,
        };
        if let Some((Panel::Inbox, scroll)) = &mut self.panel {
            *scroll = row;
        }
        self.reading = i;
    }

    /// Whether the toast's Open can take the composer now: not from a
    /// reply or a review note half written, which would go to another
    /// conversation or be lost. Without it the toast has no Open.
    pub(super) fn can_open(&self) -> bool {
        !self.task_verdict_open()
            && !self.parked_reply()
            && match &self.noting {
                Some((_, draft)) => self.input.is_empty() && (self.reading.is_none() || draft.is_empty()),
                None => self.reading.is_none() || self.input.is_empty(),
            }
    }

    /// The message opened unread, while its conversation still shows.
    /// Back, ×, Esc or another panel ends it.
    pub(in crate::app) fn holding(&self) -> Option<usize> {
        self.surface.held.and_then(|s| self.reply_index().filter(|&r| self.entries[r].serial == s))
    }

    /// The toast's Open, or the pane shown again: My messages opens on
    /// entry `i`'s conversation, read as a row's click reads it.
    pub(super) fn open_message(&mut self, i: usize) {
        // An empty note goes first. Consume any review return before opening
        // the new conversation, so its draft is not cleared on the next event.
        if matches!(self.panel, Some((Panel::Plan | Panel::Diff, _))) {
            self.close_review_panel();
        }
        self.panel = Some((Panel::Inbox, 0));
        self.read(Some(i));
    }

    pub(super) fn open_task_question(&mut self, task: i64, question: i64) -> bool {
        let record = self.hub.read(|s| {
            use crate::store::TaskWait;
            if !matches!(s.task_wait(task)?, Some(TaskWait::Reply(n) | TaskWait::HeldReply { question: n, reply: None }) if n == question) {
                return Ok(None);
            }
            s.message_at(question)
        });
        let Ok(Some((author, kind, body))) = record else { return false };
        let i = self.entries.iter().position(|e| e.post == question).unwrap_or_else(|| {
            let i = self.entry(&author, None, Kind::Post { to_me: true }, format!("[{kind}] {body}"), body);
            self.entries[i].post = question;
            i
        });
        self.open_message(i);
        self.surface.task_wait_reply = Some(question);
        true
    }

    fn can_open_returned(&self) -> bool {
        self.input.is_empty()
            && self.panel.is_none()
            && self.asks.is_empty()
            && !self.close_screen.confirming
            && !self.task_verdict_open()
            && !self.secret_window()
            && self.other_endpoints.is_none()
            && self.searching.is_none()
            && !self.tape
    }

    /// The question notice's conversation can be drawn before it is read.
    pub(super) fn hidden_question(&self, question: Option<usize>) -> Option<usize> {
        let from = self.surface.hidden_from?;
        question.filter(|&i| self.entries[i].serial >= from && self.can_open_returned())
    }

    /// On an explicit visibility event, open the newest message from the
    /// hidden interval. On input, only open the preview the person saw.
    /// Returns the field to have the keys: the reply it opened.
    pub(super) fn open_returned(&mut self, preview: Option<u64>) -> Option<&'static str> {
        let from = self.surface.hidden_from.take()?;
        let i = self.unread.iter().copied().filter(|&i| self.entries[i].serial >= from && preview.is_none_or(|s| self.entries[i].serial == s)).max();
        let i = i.filter(|_| self.can_open_returned())?;
        self.read_on_return(self.surface.browser, |app| app.changing_front(|app| app.open_message(i)));
        self.surface.returned = true;
        Some(self.editor_focus())
    }

    /// The tab's system notice clicked: show what the OSC 7501 status
    /// told of, in its order: first the entry with the serial `named`, if a
    /// local desktop project's notice named one, or what leads the text. A
    /// permission ask or plan is in the dock, so a side sheet that `covered`
    /// it closes; a turn failure's line is revealed; the newest message
    /// opens, its draft set aside. Nothing is allowed, approved or sent.
    pub(super) fn return_to_status(&mut self, covered: bool, named: Option<u64>) -> Effect {
        if self.close_screen.confirming || self.secret_window() {
            return Effect::default();
        }
        // The page showed itself before it sent the click: what that read may
        // not be what the notice told of.
        if let Some(read) = self.news.returned.take().filter(|read| read.event == Some(self.news.event) || self.unshown(&read.frame)) {
            self.unread_again(read);
        }
        let effect = self.read_on_return(self.surface.browser, |app| app.show_told(covered, named));
        if let Some(read) = &mut self.news.returned {
            read.event = None;
        }
        effect
    }

    /// Shows what the notice told of, for `return_to_status`.
    fn show_told(&mut self, covered: bool, named: Option<u64>) -> Effect {
        let mut effect = Effect::default();
        let told = self.told_entry(named).filter(|i| !self.asks.contains(i) && !self.plan_waiting(*i));
        if let Some(i) = told.filter(|i| self.unread.contains(i)) {
            self.open_message(i);
            self.surface.returned = true;
            effect.caret = Some(self.editor_focus());
        } else if let Some(i) = told {
            effect.reveal = Some(self.entries[i].serial);
        } else if !self.asks.is_empty() || (0..self.entries.len()).rev().any(|p| self.plan_waiting(p)) {
            if covered && self.panel.is_some() {
                effect = self.on_msg(Msg::ClosePanel);
            }
        } else if let Some((_, entry, _)) = self.unseen_failures().max_by_key(|&(_, entry, _)| entry) {
            effect.reveal = Some(self.entries[entry].serial);
        } else if let Some(&i) = self.unread.iter().max() {
            self.open_message(i);
            self.surface.returned = true;
            effect.caret = Some(self.editor_focus());
        }
        // its conversation still shows, beside what the notice told of
        self.read_open();
        effect
    }

    /// The post read whole is left: the draft it set aside is back, an
    /// unsent reply gone with it.
    pub(crate) fn left_post(&mut self) {
        if let Some(d) = self.surface.draft.take() {
            self.input.set(d);
        }
    }

    /// Whether `author`'s `body` answers a post of the person's (its re://N):
    /// a member's answer to them is to them, an @name or not.
    pub(in crate::app) fn answers_mine(&self, author: &str, body: &str) -> bool {
        answers_by(author, body).is_some_and(|n| self.entries.iter().any(|e| e.post == n && e.kind == Kind::Mine))
    }

    /// Each entry's conversation, as the first post of its thread: what
    /// each post answers followed back to one that answers none; none for
    /// what is not a post.
    fn threads(&self) -> Vec<Option<usize>> {
        let said = |e: &super::super::Entry| e.post > 0 && matches!(e.kind, Kind::Mine | Kind::Post { .. });
        let ids: std::collections::HashMap<i64, usize> = self.entries.iter().enumerate().filter(|(_, e)| said(e)).map(|(j, e)| (e.post, j)).collect();
        let mut roots: Vec<Option<usize>> = vec![None; self.entries.len()];
        // in post order: a post brought back after a restart comes last in
        // the stream, though older than the answers to it
        let mut order: Vec<usize> = (0..self.entries.len()).filter(|&j| said(&self.entries[j])).collect();
        order.sort_by_key(|&j| self.entries[j].post);
        for j in order {
            // an answer is newer than what it answers, so its root is known
            let e = &self.entries[j];
            let up = answers_by(&e.who, &e.detail).and_then(|n| ids.get(&n).copied()).filter(|&p| self.entries[p].post < e.post);
            roots[j] = Some(up.and_then(|p| roots[p]).unwrap_or(j));
        }
        roots
    }

    /// The posts of entry `i`'s conversation, oldest first, the person's
    /// own too; `i` alone when it is no post.
    pub(crate) fn thread(&self, i: usize) -> Vec<usize> {
        let roots = self.threads();
        match roots.get(i).copied().flatten() {
            Some(r) => {
                let mut thread: Vec<usize> = (0..roots.len()).filter(|&j| roots[j] == Some(r)).collect();
                thread.sort_by_key(|&j| self.entries[j].post);
                thread
            }
            None => vec![i],
        }
    }

    /// A post's click in the inbox: the inbox closes, the stream shows the
    /// post (everything, if a filter hid it) and it counts as read.
    pub(crate) fn goto(&mut self, i: usize) {
        self.panel = None;
        if !self.visible(&self.entries[i]) {
            self.filter = Filter::All;
        }
        self.unread.retain(|&u| u != i);
    }

    /// What /copy offers, newest first: the stream's last COPY_SHOWN
    /// messages and shell commands, each followed by the code blocks, links
    /// and commit shas in it; each its id, icon, label and the text copied.
    pub(crate) fn copy_rows(&self) -> Vec<(String, &'static str, String, String)> {
        let mut rows = Vec::new();
        let said = (0..self.entries.len()).rev().filter(|&i| self.visible(&self.entries[i])).filter_map(|i| {
            let e = &self.entries[i];
            let text = match e.kind {
                Kind::Mine | Kind::Text => e.text.clone(),
                // a post's text after its kind: "[review] …"
                Kind::Post { .. } => e.post_kind().1.to_owned(),
                // a shell command whole, from its input: the card shows its first line
                Kind::Tool(_) if e.text.starts_with("Bash ") => {
                    let input = e.detail.split("\n\n── result ──\n").next().unwrap_or_default();
                    let cmd = serde_json::from_str::<serde_json::Value>(input).ok()?["command"].as_str()?.to_owned();
                    return Some((i, "terminal", format!("$ {}", cmd.lines().next().unwrap_or_default()), cmd));
                }
                _ => return None,
            };
            let who = if e.kind == Kind::Mine { "you".to_owned() } else { format!("@{}", e.who) };
            Some((i, "message", format!("{who}: {}", text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default()), text))
        });
        for (i, icon, label, text) in said.take(COPY_SHOWN) {
            let inside = if icon == "message" { copy_pieces(&text) } else { Vec::new() };
            rows.push((i.to_string(), icon, label, text));
            for (k, (icon, piece)) in inside.into_iter().enumerate() {
                rows.push((format!("{i}.{k}"), icon, piece.lines().next().unwrap_or_default().to_owned(), piece));
            }
        }
        rows
    }

    /// The /copy panel, as tern's picker: what `copy_rows` offers, the
    /// picked one whole in the preview. A click on the preview is tern's
    /// own copy; Enter, or a click on a row, writes OSC 52, which tern
    /// takes only with Programs copy on.
    pub(super) fn copy_picker(&self) -> Node<Msg> {
        use ui::{PickerAction, PickerItem};
        let rows = self.copy_rows();
        let picked = rows.iter().find(|r| r.0 == self.copy_pick).or(rows.first());
        let items: Vec<PickerItem> = rows
            .iter()
            .map(|(id, icon, label, _)| {
                let mut item = PickerItem::new(id, label.clone());
                item.icon = Some((*icon).into());
                item
            })
            .collect();
        let mut picker = match picked {
            // tern copies a click on it itself, with no OSC 52 permission
            Some((_, _, _, text)) => ui::picker()
                .preview(ui::PickerPreview::Side)
                .subtitle("Click the preview to copy it".to_owned())
                .child(Node::from(ui::code(text.clone()).key("text")).prop("actions", serde_json::json!({"click": "copy", "dblclick": "copy"}))),
            None => ui::picker().preview(ui::PickerPreview::None).empty(crate::app::empty::COPY),
        };
        // the page shows it only on a phone, where the note on the preview
        // has no room
        if let Some((id, ..)) = picked.filter(|_| self.surface.browser) {
            picker = picker
                .actions(vec![PickerAction { id: "copy".into(), label: Some("Copy".into()), primary: Some(true), ..Default::default() }])
                .on_action("copy", Msg::Copy(id.clone()));
        }
        picker
            .key("copy")
            .size(ui::PickerSize::Lg)
            .title("Copy".to_owned())
            .icon("copy")
            .noun("rows")
            .items(items)
            .selected(picked.map(|r| r.0.clone()).unwrap_or_default())
            .on_select(|id| Msg::CopyPick(id.to_owned()))
            .on_activate(|id| Msg::Copy(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    /// A member picked in the Context picker; with `ask` its /context is
    /// asked, unless one already waits; its reply comes once its turn ends.
    pub(crate) fn pick_context(&mut self, name: &str, ask: bool) {
        self.context_pick = name.to_owned();
        let Some(a) = self.agents.iter_mut().find(|a| !a.removed && a.name == name) else {
            return;
        };
        if !ask || !a.harness.features().context || a.context_waits() {
            return;
        }
        if let Err(e) = a.ask_context(crate::agents::ContextFor::Person) {
            self.error(format!("could not reach @{name}: {e}"));
        }
    }

    /// The /context picker, as the Branch one: the members, each with how
    /// full its context is; the picked one's last /context table in the
    /// preview, and whether a newer one waits for its turn to end.
    pub(super) fn context_picker(&self) -> Node<Msg> {
        use ui::{BadgeSpec, PickerItem, Tone};
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let items: Vec<PickerItem> = members
            .iter()
            .map(|a| {
                let mut item = PickerItem::new(&a.name, format!("@{}", a.name));
                item.mark = Some(self.member_mark(&a.name));
                if a.window > 0 {
                    item.detail = Some(format!("{} tokens", super::super::of_window(a)).into());
                }
                if a.context_waits() {
                    item.badges.push(BadgeSpec::new("asked").tone(Tone::Info));
                }
                item
            })
            .collect();
        let picked = members.iter().find(|a| a.name == self.context_pick).or(members.first());
        let mut preview: Vec<Node<Msg>> = Vec::new();
        if let Some(a) = picked {
            // an OpenAI member's: its last request's tokens
            let requested = super::super::requested(a, self.route(a));
            let saved = self.usages.get(&a.name).filter(|_| a.harness.features().context).or(requested.as_ref());
            if let Some(w) = super::super::context_wait(a, saved.is_some()) {
                preview.push(ui::empty(w).key("wait").into());
            }
            if let Some(u) = saved {
                preview.extend(context_rows(&super::super::live(u, a.context)));
            }
        }
        let picker = match picked {
            Some(_) => ui::picker().preview(ui::PickerPreview::Side).child(ui::col().key("preview").gap("md").children(preview)),
            None => ui::picker().preview(ui::PickerPreview::None).empty(crate::app::empty::MEMBERS),
        };
        picker
            .key("context")
            .role("collab.context")
            .size(ui::PickerSize::Lg)
            .title("Context".to_owned())
            .icon("gauge")
            .noun("members")
            .items(items)
            .selected(picked.map(|a| a.name.clone()).unwrap_or_default())
            .on_select(|id| Msg::ContextPick(id.to_owned()))
            .on_activate(|id| Msg::ContextAsk(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }
}
