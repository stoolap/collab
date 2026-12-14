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

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::*;

/// What a row of My messages is, in the order a tab shows them: first
/// what waits on the person, the most urgent first, then the rest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(in crate::tui) enum Category {
    Failed,
    Plan,
    Question,
    Poll,
    Review,
    Answer,
    Finding,
    Decision,
    Finished,
    Note,
}

impl Category {
    /// A post's category by its kind; a done notice's is Finished.
    fn of(e: &super::super::Entry, review: bool) -> Self {
        if review {
            return Self::Review;
        }
        if e.kind == Kind::Notice && e.topic == "done" {
            return Self::Finished;
        }
        match e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or("", |(k, _)| k) {
            "plan" => Self::Plan,
            "question" | "ask" => Self::Question,
            "poll" => Self::Poll,
            "answer" => Self::Answer,
            "finding" => Self::Finding,
            "decision" => Self::Decision,
            _ => Self::Note,
        }
    }

    /// Its name on the row.
    pub(in crate::tui) fn label(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Plan => "plan",
            Self::Question => "question",
            Self::Poll => "poll",
            Self::Review => "review",
            Self::Answer => "answer",
            Self::Finding => "finding",
            Self::Decision => "decision",
            Self::Finished => "finished",
            Self::Note => "note",
        }
    }

    /// Its icon in tern.
    pub(in crate::tui) fn icon(self) -> &'static str {
        match self {
            Self::Failed => "warn",
            Self::Plan => "flow",
            Self::Question => "help",
            Self::Poll => "list-checks",
            Self::Review => "diff",
            Self::Answer => "message",
            Self::Finding => "search",
            Self::Decision => "scale",
            Self::Finished => "check",
            Self::Note => "note",
        }
    }

    /// Its color in tern; the terminal's follow it.
    pub(in crate::tui) fn token(self) -> ui::Token {
        match self {
            Self::Failed => ui::Token::Error,
            Self::Plan | Self::Decision => ui::Token::Accent,
            Self::Question | Self::Poll => ui::Token::Warning,
            Self::Review | Self::Finding => ui::Token::Info,
            Self::Answer | Self::Finished => ui::Token::Success,
            Self::Note => ui::Token::Muted,
        }
    }
}

/// Which conversation a row is, kept while replies come and the stream
/// is cut: its first post's id; a failure's member; else its entry.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::tui) enum RowId {
    Post(i64),
    Failed(usize),
    Entry(usize),
}

/// A row of My messages: a conversation, or a member's failed turn.
#[derive(Clone, Debug)]
pub(in crate::tui) struct Row {
    pub id: RowId,
    /// Its newest post to the person, or the failure.
    pub i: usize,
    /// The post that waits on the person, which its buttons act on.
    pub cause: Option<usize>,
    pub category: Category,
    /// In the Waiting tab: something in it waits on the person's action.
    pub waiting: bool,
    /// Its task's title, else what the person wrote that it answers, else
    /// its first line.
    pub subject: String,
    /// Who wrote its newest post, its kind and how many posts it holds.
    pub who: String,
    /// Any post in it is unread.
    pub unread: bool,
}

/// My messages' own state.
#[derive(Default)]
pub(in crate::tui) struct Mailbox {
    /// The entries the person marked Done: kept in the stream file.
    pub done: HashSet<usize>,
    /// The failures the person opened: they still wait, but tern's tab no
    /// longer says error for them.
    pub seen: HashSet<usize>,
    /// The tab the person picked: Some(true) Waiting, Some(false) Info;
    /// None follows what waits.
    pub tab: Option<bool>,
    /// The person hid the sidebar: kept in the data directory's `inbox`.
    pub hidden: bool,
    /// The keys go to the sidebar, not the composer: Ctrl+P gives them,
    /// Esc gives them back.
    pub keys: bool,
    /// The sidebar's picked row: a reply to it or a new row keeps it.
    pub pick: Option<RowId>,
    /// The terminal's width as last drawn; tern's is the surface's.
    pub width: Cell<u32>,
    generation: Cell<u64>,
    rows: Cached<RowsKey, Rc<Rows>>,
    /// The open row, by its entry: a frame does not search its thread again.
    open: Cached<(RowsKey, usize), OpenRow>,
    /// tern's sidebar as last built: a frame with no change sends it again.
    side: Cached<(RowsKey, bool, Option<usize>, bool), Node<Msg>>,
}

/// My messages' rows: what waits first, so each tab is a slice.
pub(in crate::tui) struct Rows {
    all: Vec<Row>,
    waiting: usize,
    by_id: HashMap<RowId, usize>,
}

impl std::ops::Deref for Rows {
    type Target = [Row];
    fn deref(&self) -> &[Row] {
        &self.all
    }
}

impl Rows {
    /// How many rows wait on the person.
    pub(in crate::tui) fn waiting(&self) -> usize {
        self.waiting
    }
}

/// One tab of My messages: a slice of the rows, no copy.
pub(in crate::tui) struct Tab {
    rows: Rc<Rows>,
    waiting: bool,
}

impl std::ops::Deref for Tab {
    type Target = [Row];
    fn deref(&self) -> &[Row] {
        let w = self.rows.waiting;
        if self.waiting { &self.rows.all[..w] } else { &self.rows.all[w..] }
    }
}

impl Tab {
    /// The place in this tab of the row `id`, if it is in it.
    pub(in crate::tui) fn find(&self, id: RowId) -> Option<usize> {
        let n = *self.rows.by_id.get(&id)?;
        let w = self.rows.waiting;
        if self.waiting { (n < w).then_some(n) } else { n.checked_sub(w) }
    }
}

/// An open row's post and its buttons, each its label and what its click
/// sends.
pub(in crate::tui) type OpenRow = (Rc<str>, Rc<[(&'static str, Msg)]>);

/// What the cached rows were built from: the change count, the stream's
/// length and how many failures show.
type RowsKey = (u64, usize, usize);
/// A value and what it was built from.
type Cached<K, V> = RefCell<Option<(K, V)>>;

/// The sidebar's width, in columns.
pub(in crate::tui) const SIDE_W: u32 = 44;
/// The most rows tern's sidebar sends past the picked one's place.
const SIDE_SHOWN: usize = 40;
/// The least the stream keeps beside the sidebar: a narrower window has
/// My messages as a popup.
const STREAM_MIN: u32 = 80;
/// The data directory's file that says the person hid the sidebar.
const HIDDEN_FILE: &str = "inbox";

impl Mailbox {
    /// Whether the person hid the sidebar, as the data directory keeps it.
    pub(in crate::tui) fn load(data: &std::path::Path) -> Self {
        Self { hidden: std::fs::read_to_string(data.join(HIDDEN_FILE)).is_ok_and(|s| s.trim() == "hidden"), ..Self::default() }
    }
}

impl App {
    pub(in crate::tui) fn unseen_failures(&self) -> impl Iterator<Item = (usize, usize, &'static str)> + '_ {
        self.surface.unseen_failures.iter().filter_map(|(&member, &(entry, why))| {
            let a = &self.agents[member];
            (!a.removed && a.since.is_none()).then_some((member, entry, why))
        })
    }

    /// The toast: the newest message for the person, who wrote and its
    /// first line; else the latest notice that moved the work (merged,
    /// approved, sent back), who did what and the task's title. Its entry,
    /// head, line under it and tone ("info", "success" or "error").
    pub(super) fn toast(&self) -> Option<(usize, String, String, &'static str)> {
        let news = self
            .tern_drawn(false)
            .find(|&i| self.entries[i].kind == Kind::Notice && matches!(loud(&self.entries[i]), Some(ui::Token::Success | ui::Token::Warning)));
        // a message for the person, newer than the news
        if let Some(i) = self.unread.iter().copied().max().filter(|&m| news.is_none_or(|n| m > n)) {
            let e = &self.entries[i];
            let body = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b);
            return Some((i, format!("@{} wrote to you", e.who), body.lines().next().unwrap_or_default().to_owned(), "info"));
        }
        let i = news?;
        let e = &self.entries[i];
        // its head: who did what; the task's title under it, not the note
        let (head, title, _) = notice_parts(&e.text);
        // tern's toast has no warning tone: error is the one with the warn icon
        let tone = if loud(e) == Some(ui::Token::Success) { "success" } else { "error" };
        Some((i, head.to_owned(), title.to_owned(), tone))
    }

    /// My messages' rows: those waiting on the person first, then the rest;
    /// in each, by category, then newest first. Built once per change (see
    /// `inbox_changed`), not per frame.
    pub(in crate::tui) fn inbox(&self) -> Rc<Rows> {
        let key = self.rows_key();
        if let Some((k, rows)) = &*self.mailbox.rows.borrow()
            && *k == key
        {
            return rows.clone();
        }
        let all = self.inbox_rows();
        let waiting = all.partition_point(|r| r.waiting);
        let by_id = all.iter().enumerate().map(|(n, r)| (r.id, n)).collect();
        let rows = Rc::new(Rows { all, waiting, by_id });
        *self.mailbox.rows.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    fn rows_key(&self) -> RowsKey {
        // a member's new turn hides its failure with no call to
        // inbox_changed: how many show is in the key
        (self.mailbox.generation.get(), self.entries.len(), self.unseen_failures().count())
    }

    /// The rows of one tab of My messages.
    pub(in crate::tui) fn inbox_tab(&self, waiting: bool) -> Tab {
        Tab { rows: self.inbox(), waiting }
    }

    /// The tab My messages shows: the waiting one while it has rows, unless
    /// the person picked the other.
    pub(in crate::tui) fn inbox_waiting_tab(&self) -> bool {
        self.mailbox.tab.unwrap_or_else(|| self.inbox().waiting > 0)
    }

    /// My messages' seg on the bar, after its icon: "3 waiting" while
    /// something waits on the person, else "messages · 2 new" while
    /// something is unread, else "messages".
    pub(in crate::tui) fn inbox_seg(&self) -> String {
        let waiting = self.inbox().waiting;
        let unread = self.unread.len() + self.unseen_failures().count();
        match (waiting, unread) {
            (0, 0) => "messages".to_owned(),
            (0, n) => format!("messages · {n} new"),
            (n, _) => format!("{n} waiting"),
        }
    }

    /// Something My messages shows changed: its rows are built again at
    /// the next frame. Every change to what `inbox_rows` reads calls it.
    pub(in crate::tui) fn inbox_changed(&self) {
        self.mailbox.generation.set(self.mailbox.generation.get().wrapping_add(1));
    }

    fn inbox_rows(&self) -> Vec<Row> {
        let me = format!("@{}", self.opts.human);
        let roots = self.threads();
        let root = |j: usize| roots[j].unwrap_or(j);
        // each conversation's posts, oldest first, in one pass
        let mut threads: HashMap<usize, Vec<usize>> = HashMap::new();
        for (j, r) in roots.iter().enumerate() {
            if let Some(r) = r {
                threads.entry(*r).or_default().push(j);
            }
        }
        let asks: HashSet<i64> = self.questions.iter().map(|q| q.id).collect();
        let mut rows: Vec<Row> = self
            .unseen_failures()
            .map(|(member, i, _)| Row {
                id: RowId::Failed(member),
                i,
                cause: Some(i),
                category: Category::Failed,
                waiting: !self.mailbox.done.contains(&i),
                // "@ann's turn failed", "@ann did not start: …"
                subject: self.entries[i].text.lines().next().unwrap_or_default().to_owned(),
                who: format!("@{}", self.agents[member].name),
                unread: !self.mailbox.seen.contains(&i),
            })
            .collect();
        let mut seen = HashSet::new();
        let mut info = 0;
        for i in (0..self.entries.len()).rev() {
            let e = &self.entries[i];
            let ask = e.text.starts_with("[ask] ") && asks.contains(&e.post);
            if !(e.kind == (Kind::Post { to_me: true }) || ask || self.review_for_me(e)) || !seen.insert(root(i)) {
                continue;
            }
            let one = [i];
            let thread = threads.get(&root(i)).map_or(&one[..], Vec::as_slice);
            let (category, cause) = self.waits(thread, &asks);
            // Done on a post at or after what waits settles it
            let waiting = cause.is_some_and(|c| !thread.iter().any(|j| *j >= c && self.mailbox.done.contains(j)));
            if !waiting {
                if info >= MEMBER_SHOWN {
                    continue;
                }
                info += 1;
            }
            let category = if waiting { category } else { Category::of(e, self.review_for_me(e)) };
            let (kind, body) = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).unwrap_or(("", &e.text));
            let first = text::unheaded(body).lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
            // all of them are to the person: its name leading one says nothing
            let first = first.strip_prefix(&me).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
            // the subject: its task's title, else what the person wrote that
            // it answers, else its own first line
            let task = e.about.task.and_then(|t| self.titles.get(&t));
            let mine = thread.first().map(|&r| &self.entries[r]).filter(|r| r.kind == Kind::Mine);
            let subject = match (task, mine) {
                (Some(t), _) => t.clone(),
                (None, Some(r)) => text::unheaded(&r.text).lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned(),
                (None, None) => first.to_owned(),
            };
            let mut who = if kind.is_empty() { format!("@{}", e.who) } else { format!("@{} · {kind}", e.who) };
            if thread.len() > 1 {
                who.push_str(&format!(" · {} messages", thread.len()));
            }
            rows.push(Row {
                id: self.row_id(root(i)),
                i,
                cause: cause.filter(|_| waiting),
                category,
                waiting,
                // plain text: no markdown marks in a one-line glimpse
                subject: subject.replace(['*', '`'], ""),
                who,
                unread: thread.iter().any(|j| self.unread.contains(j)),
            });
        }
        rows.sort_by_key(|r| (!r.waiting, r.category, std::cmp::Reverse(r.i)));
        rows
    }

    /// The id of the conversation whose first post is entry `root`.
    fn row_id(&self, root: usize) -> RowId {
        match self.entries[root].post {
            0 => RowId::Entry(root),
            id => RowId::Post(id),
        }
    }

    /// The id of the row whose newest post is entry `i`.
    fn id_of(&self, i: usize) -> Option<RowId> {
        self.inbox().iter().find(|r| r.i == i).map(|r| r.id)
    }

    /// What in a conversation waits on the person, its category and the
    /// post that waits; None for a conversation that waits on nothing.
    /// Only what is sure: a plan for their verdict, a task for their
    /// review, a question or an ask not answered, a poll not voted on.
    fn waits(&self, thread: &[usize], asks: &HashSet<i64>) -> (Category, Option<usize>) {
        // the most urgent; of one category the newest, so a Done before
        // it does not settle it
        let mut found: Option<(Category, usize)> = None;
        let mut keep = |c: Category, j: usize| {
            if found.is_none_or(|(f, _)| c <= f) {
                found = Some((c, j));
            }
        };
        for (n, &j) in thread.iter().enumerate() {
            let e = &self.entries[j];
            let answered = || thread[n + 1..].iter().any(|&k| self.entries[k].kind == Kind::Mine);
            if self.plan_waiting(j) {
                keep(Category::Plan, j);
            } else if self.review_for_me(e) {
                keep(Category::Review, j);
            } else if (e.text.starts_with("[ask] ") && asks.contains(&e.post))
                || (e.kind == (Kind::Post { to_me: true }) && e.text.starts_with("[question] ") && !answered())
            {
                keep(Category::Question, j);
            } else if e.text.starts_with("[poll] ")
                && let Some(id) = opened(&e.text)
                && self.hub.ballot(id, &self.opts.human, &mut Vec::new()).unwrap_or(false)
            {
                keep(Category::Poll, j);
            }
        }
        match found {
            Some((c, j)) => (c, Some(j)),
            None => (Category::Note, None),
        }
    }

    /// The screen's width in columns: tern's surface, or the terminal as
    /// last drawn.
    fn screen_cols(&self) -> u32 {
        if self.tern { self.surface.cols } else { self.mailbox.width.get() }
    }

    /// Whether the window is wide enough for the sidebar: the stream keeps
    /// STREAM_MIN columns beside it.
    pub(in crate::tui) fn side_fits(&self) -> bool {
        self.screen_cols() >= SIDE_W + STREAM_MIN
    }

    /// Whether My messages shows as the sidebar: wide enough, not hidden.
    pub(in crate::tui) fn inbox_side(&self) -> bool {
        !self.mailbox.hidden && self.side_fits()
    }

    /// The person hides or shows the sidebar; the data directory keeps
    /// the choice. A failed write is logged: it stays as picked this run.
    pub(in crate::tui) fn hide_side(&mut self, hidden: bool) {
        self.mailbox.hidden = hidden;
        self.mailbox.keys &= !hidden;
        let file = self.paths.data.join(HIDDEN_FILE);
        let kept = if hidden {
            std::fs::write(&file, "hidden\n")
        } else {
            std::fs::remove_file(&file).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
        };
        if let Err(e) = kept {
            crate::log!("collab: could not keep the sidebar's choice in {}: {e}", file.display());
        }
    }

    /// The sidebar's tab and the place in it of its picked row: the one
    /// picked while it is still in the tab, else the tab's first.
    pub(in crate::tui) fn side_tab(&self) -> (Tab, Option<usize>) {
        let tab = self.inbox_tab(self.inbox_waiting_tab());
        let at = self.mailbox.pick.and_then(|id| tab.find(id)).or((!tab.is_empty()).then_some(0));
        (tab, at)
    }

    /// Ctrl+P: with the sidebar shown, the keys go to it, and a second
    /// Ctrl+P hides it; hidden in a wide window, it shows with the keys;
    /// in a narrow one My messages opens or closes as a popup.
    pub(in crate::tui) fn inbox_key(&mut self) {
        if matches!(self.panel, Some((Panel::Inbox, _))) {
            self.panel = None;
        } else if self.inbox_side() {
            if self.mailbox.keys {
                self.hide_side(true);
            } else {
                self.mailbox.keys = true;
            }
        } else if self.side_fits() {
            self.hide_side(false);
            self.mailbox.keys = true;
        } else {
            self.panel = Some((Panel::Inbox, 0));
        }
    }

    /// A key while the sidebar has the keys; false gives it back to the
    /// composer, which takes it: what is typed is never lost.
    pub(in crate::tui) fn side_key(&mut self, k: KeyEvent) -> bool {
        if !self.mailbox.keys || !self.inbox_side() || self.panel.is_some() {
            self.mailbox.keys = false;
            return false;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let (rows, at) = self.side_tab();
        let at = at.unwrap_or(0);
        match k.code {
            KeyCode::Up => self.mailbox.pick = rows.get(at.saturating_sub(1)).map(|r| r.id),
            KeyCode::Down => self.mailbox.pick = rows.get((at + 1).min(rows.len().saturating_sub(1))).map(|r| r.id),
            KeyCode::Tab => self.inbox_tab_to(!self.inbox_waiting_tab()),
            KeyCode::Enter => {
                if let Some(r) = rows.get(at) {
                    self.inbox_act(r.i);
                }
            }
            KeyCode::Char('e') if ctrl => {
                if let Some(r) = rows.get(at) {
                    self.inbox_done(r.i);
                }
            }
            KeyCode::Esc => self.mailbox.keys = false,
            _ => {
                self.mailbox.keys = false;
                return false;
            }
        }
        true
    }

    /// The buttons under a picked row, each its label and what its click
    /// sends: what the row waits on done at once, then Done; else Open.
    /// They act on the post that waits, the one the row shows.
    fn row_actions(&self, r: &Row) -> Vec<(&'static str, Msg)> {
        let mut acts = Vec::new();
        match r.category {
            _ if !r.waiting => {}
            Category::Plan if let Some(p) = r.cause.filter(|&p| self.plan_waiting(p)) => {
                acts.push(("Approve", Msg::PlanApprove(p)));
                acts.push(("Send back", Msg::PlanBack(p)));
            }
            Category::Review if let Some(id) = r.cause.map(|j| &self.entries[j]).filter(|e| self.review_for_me(e)).and_then(done_task) => {
                acts.push(("Diff", Msg::Diff(id)));
                acts.push(("Approve", Msg::Review(id, "ok".into())));
                acts.push(("Send back", Msg::Review(id, "back".into())));
            }
            Category::Question if !self.entries[r.i].text.starts_with("[ask] ") => acts.push(("Reply", Msg::InboxAct(r.i))),
            Category::Poll => acts.push(("Vote", Msg::InboxAct(r.i))),
            Category::Failed => acts.push(("Retry", Msg::Retry(r.i))),
            _ => {}
        }
        if r.waiting {
            acts.push(("Done", Msg::InboxDone(r.i)));
        }
        if !acts.iter().any(|(_, m)| matches!(m, Msg::InboxAct(_))) && r.category != Category::Failed {
            acts.push(("Open", Msg::InboxAct(r.i)));
        }
        acts
    }

    /// The picked row opened in the sidebar: who wrote the post its
    /// buttons act on and that post as written (else its newest post not
    /// the person's), and its buttons. Built once per change: both search
    /// its thread.
    pub(in crate::tui) fn open_row(&self, r: &Row) -> OpenRow {
        let key = (self.rows_key(), r.i);
        if let Some((k, open)) = &*self.mailbox.open.borrow()
            && *k == key
        {
            return open.clone();
        }
        // a failure: what to do, then the error
        let body: Rc<str> = match self.unseen_failures().find(|f| f.1 == r.i) {
            Some((_, _, why)) => format!("{why}\n\n{}", self.entries[r.i].detail.trim()).into(),
            None => r
                .cause
                .or_else(|| self.thread(r.i).into_iter().rev().find(|&j| self.entries[j].kind != Kind::Mine))
                .map(|j| {
                    let e = &self.entries[j];
                    let kind = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or("", |(k, _)| k);
                    let at = self.surface.clock(&e.at);
                    let head = if kind.is_empty() { format!("**@{}** · {at}", e.who) } else { format!("**@{}** · {kind} · {at}", e.who) };
                    format!("{head}\n\n{}", text::unheaded(&e.detail))
                })
                .unwrap_or_default()
                .into(),
        };
        let open = (body, self.row_actions(r).into());
        *self.mailbox.open.borrow_mut() = Some((key, open.clone()));
        open
    }

    /// tern's tabs of My messages, each with how many rows it has.
    pub(super) fn inbox_tabs(&self) -> Node<Msg> {
        let rows = self.inbox();
        let n = rows.waiting;
        ui::tabs()
            .key("tabs")
            .active(if self.inbox_waiting_tab() { "waiting" } else { "info" }.to_owned())
            .tab("waiting", format!("Waiting {n}"))
            .tab("info", format!("Info {}", rows.len() - n))
            .on_select(|id| Msg::InboxTab(id == "waiting"))
            .into()
    }

    /// A row in tern: its category's icon, an unread one with a dot and
    /// in bold; its subject, who wrote it under it, and at the right its
    /// category and time in the category's color.
    pub(super) fn inbox_item(&self, r: &Row) -> ui::Item<Msg> {
        let subject = match r.unread {
            true => vec![ui::span("● ").style(ui::Token::Accent), ui::span(r.subject.clone()).style(ui::Token::Strong)],
            false => vec![ui::span(r.subject.clone())],
        };
        let when = vec![
            ui::span(r.category.label()).style(r.category.token()),
            ui::span(format!(" · {}", self.surface.clock(&self.entries[r.i].at))).style(ui::Token::Muted),
        ];
        ui::item(subject).key(r.i).icon(r.category.icon()).detail(r.who.clone()).value(when)
    }

    /// What an empty tab says.
    fn inbox_empty_node(waiting: bool) -> Node<Msg> {
        match waiting {
            true => ui::empty("Nothing waits on you").key("none").prop("icon", "inbox").text("Plans, questions and polls for you show here.").into(),
            false => ui::empty("Nothing for you yet").key("none").prop("icon", "inbox").text("Posts that mention you show here.").into(),
        }
    }

    /// My messages as tern's popup list: the tabs, then a tab's rows; a
    /// click opens one whole, as Enter on it.
    pub(super) fn inbox_list(&self, row: u16) -> Vec<Node<Msg>> {
        let waiting = self.inbox_waiting_tab();
        let rows = self.inbox_tab(waiting);
        if rows.is_empty() {
            return vec![self.inbox_tabs(), Self::inbox_empty_node(waiting)];
        }
        let picked = rows.get(row as usize).or(rows.last()).map(|r| format!("layer.inbox.posts.{}", r.i)).unwrap_or_default();
        let items: Vec<Node<Msg>> = rows.iter().map(|r| self.inbox_item(r).into()).collect();
        let list = ui::list().key("posts").selected(picked).children(items).on_select(|id| Msg::Read(id.rsplit('.').next().and_then(|n| n.parse().ok())));
        vec![self.inbox_tabs(), list.into()]
    }

    /// The sidebar in tern, at the stream's right: its head with ×, the
    /// tabs, a tab's rows, the picked one open in place with its newest
    /// post and its buttons. Built once per change, not per frame.
    pub(super) fn inbox_side_node(&self) -> Node<Msg> {
        let (rows, at) = self.side_tab();
        let key = (self.rows_key(), rows.waiting, at, self.surface.hour12);
        if let Some((k, side)) = &*self.mailbox.side.borrow()
            && *k == key
        {
            return side.clone();
        }
        let side = self.build_side(&rows, at);
        *self.mailbox.side.borrow_mut() = Some((key, side.clone()));
        side
    }

    fn build_side(&self, rows: &Tab, at: Option<usize>) -> Node<Msg> {
        let hide = ui::button("")
            .key("hide")
            .icon("x")
            .variant(ui::ButtonVariant::Quiet)
            .size(ui::ButtonSize::Sm)
            .prop("title", "Hide · Ctrl+P twice")
            .on_click(Msg::InboxHide);
        let head = buttons_row("head")
            .child(ui::text(vec![ui::span("My messages").style(ui::Token::Strong)]).key("title"))
            .child(ui::text(vec![ui::span("Ctrl+P pick · Ctrl+E done").style(ui::Token::Muted)]).key("keys"))
            .child(hide);
        let mut parts: Vec<Node<Msg>> = vec![head.into(), self.inbox_tabs()];
        match at {
            None => parts.push(Self::inbox_empty_node(rows.waiting)),
            Some(at) => {
                // the rows up to the picked one, it open, then the rest
                let list = |key: &str, rows: &[Row], selected: String| -> Node<Msg> {
                    ui::list()
                        .key(key.to_owned())
                        .selected(selected)
                        .children(rows.iter().map(|r| Node::from(self.inbox_item(r))))
                        .on_select(|id| Msg::InboxPick(id.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX)))
                        .into()
                };
                let mut inside = vec![list("above", &rows[..=at], format!("layer.side.rows.above.{}", rows[at].i))];
                if let Some(r) = rows.get(at) {
                    let (body, acts) = self.open_row(r);
                    let acts = acts.iter().fold(buttons_row("acts"), |b, (label, msg)| {
                        let primary = matches!(*label, "Approve" | "Reply" | "Vote" | "Retry");
                        let button = ui::button(*label).key(label.to_lowercase().replace(' ', "-")).size(ui::ButtonSize::Sm).on_click(msg.clone());
                        b.child(if primary { button.variant(ui::ButtonVariant::Primary) } else { button })
                    });
                    let body: String = body.lines().take(super::super::sidebar::BODY_LINES).collect::<Vec<_>>().join("\n");
                    inside.push(ui::col().key("open").role("collab.side-open").child(ui::md(body).key("body")).child(acts).into());
                }
                // SIDE_SHOWN rows at most, and through the picked one: a
                // long tab costs a frame no more; ↓ reaches the rest
                let end = rows.len().min((at + 1).max(SIDE_SHOWN));
                if at + 1 < end {
                    inside.push(list("below", &rows[at + 1..end], String::new()));
                }
                if end < rows.len() {
                    let more = format!("{} more · Ctrl+P, then ↓", rows.len() - end);
                    inside.push(ui::text(vec![ui::span(more).style(ui::Token::Muted)]).key("more").into());
                }
                parts.push(ui::scroll().key("rows").prop("grow", true).children(inside).into());
            }
        }
        ui::col().key("side").role("collab.side").children(parts).into()
    }

    /// A sidebar row clicked: it is picked and its newest post shows, so
    /// it is read; one that waits still waits.
    pub(in crate::tui) fn inbox_pick(&mut self, i: usize) {
        if i >= self.entries.len() {
            return;
        }
        self.mailbox.pick = self.id_of(i);
        let thread = self.thread(i);
        self.unread.retain(|u| !thread.contains(u));
        self.inbox_changed();
    }

    /// The person picked a tab of My messages: its first row is picked.
    pub(in crate::tui) fn inbox_tab_to(&mut self, waiting: bool) {
        self.mailbox.tab = Some(waiting);
        self.mailbox.pick = self.inbox_tab(waiting).first().map(|r| r.id);
        if let Some((Panel::Inbox, row)) = &mut self.panel {
            *row = 0;
        }
    }

    /// Enter on a row of the sidebar, or its click: a waiting plan opens
    /// in the Plan panel, where `a` approves it; a poll's ballot shows; an
    /// ask's card is in sight already; the rest open their conversation,
    /// to read whole and reply.
    pub(in crate::tui) fn inbox_act(&mut self, i: usize) {
        let row = self.inbox().iter().find(|r| r.i == i).cloned();
        self.mailbox.pick = row.as_ref().map(|r| r.id);
        let thread = self.thread(i);
        // what the row waits on, as its buttons
        let cause = row.as_ref().and_then(|r| r.cause);
        let plan = cause.filter(|&p| self.plan_waiting(p));
        let poll = cause.and_then(|j| opened(&self.entries[j].text).filter(|_| self.entries[j].text.starts_with("[poll] ")));
        self.mailbox.keys = false;
        match row.map(|r| (r.waiting, r.category)) {
            Some((true, Category::Plan)) if let Some(p) = plan => {
                self.unread.retain(|u| !thread.contains(u));
                self.inbox_changed();
                self.open_plan(p);
            }
            Some((true, Category::Poll)) if let Some(id) = poll => {
                self.unread.retain(|u| !thread.contains(u));
                self.inbox_changed();
                // its card over the composer, as a click on its seg
                self.bring(id);
                self.poll_at = (id, 0);
            }
            Some((true, Category::Question)) if self.entries[i].text.starts_with("[ask] ") => {
                self.unread.retain(|u| !thread.contains(u));
                self.inbox_changed();
            }
            _ => {
                self.panel = Some((Panel::Inbox, 0));
                self.read(Some(i));
            }
        }
    }

    /// The person's Done on a row of My messages: it no longer waits on
    /// them, and it is read.
    pub(in crate::tui) fn inbox_done(&mut self, i: usize) {
        if let Some(member) = self.entries.get(i).and_then(|e| e.agent)
            && self.surface.unseen_failures.get(&member).is_some_and(|&(entry, _)| entry == i)
        {
            self.surface.unseen_failures.remove(&member);
        }
        self.mailbox.done.insert(i);
        let thread = self.thread(i);
        self.unread.retain(|u| !thread.contains(u));
        self.inbox_changed();
    }

    /// The conversation of entry `i` as My messages shows it, oldest first:
    /// each post, its time and kind, and its body as written, without whom
    /// it reached or a reply's head.
    pub(in crate::tui) fn conversation(&self, i: usize) -> Vec<(usize, String, String)> {
        self.thread(i)
            .into_iter()
            .map(|j| {
                let e = &self.entries[j];
                let kind = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or("", |(k, _)| k);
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
    pub(in crate::tui) fn read(&mut self, i: Option<usize>) {
        // a failure opened still waits: Done, Retry or its member's next
        // turn settles it
        if let Some(i) = i {
            if self.inbox_failure(i) {
                self.mailbox.seen.insert(i);
            }
            // the whole conversation shows, so all of it is read
            let thread = self.thread(i);
            self.unread.retain(|u| !thread.contains(u));
            self.inbox_changed();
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
                self.inbox_tab(self.inbox_waiting_tab()).iter().position(|row| thread.contains(&row.i)).unwrap_or(0) as u16
            }
            _ => 0,
        };
        if let Some((Panel::Inbox, scroll)) = &mut self.panel {
            *scroll = row;
        }
        self.reading = i;
    }

    /// The post read whole is left: the draft it set aside is back, an
    /// unsent reply gone with it.
    pub(in crate::tui) fn left_post(&mut self) {
        if let Some(d) = self.surface.draft.take() {
            self.input.set(d);
        }
    }

    /// Whether `body` answers a post of the person's (its re://N): a
    /// member's answer to them is to them, an @name or not.
    pub(in crate::tui) fn answers_mine(&self, body: &str) -> bool {
        answers(body).is_some_and(|n| self.entries.iter().any(|e| e.post == n && e.kind == Kind::Mine))
    }

    /// Each entry's conversation, as the first post of its thread: what
    /// each post answers followed back to one that answers none; none for
    /// what is not a post.
    fn threads(&self) -> Vec<Option<usize>> {
        let said = |e: &super::super::Entry| e.post > 0 && matches!(e.kind, Kind::Mine | Kind::Post { .. });
        let ids: std::collections::HashMap<i64, usize> = self.entries.iter().enumerate().filter(|(_, e)| said(e)).map(|(j, e)| (e.post, j)).collect();
        let mut roots: Vec<Option<usize>> = Vec::with_capacity(self.entries.len());
        for (j, e) in self.entries.iter().enumerate() {
            // an answer comes after what it answers, so its root is known
            let up = answers(&e.detail).and_then(|n| ids.get(&n).copied()).filter(|&p| p < j);
            roots.push(said(e).then(|| up.and_then(|p| roots[p]).unwrap_or(j)));
        }
        roots
    }

    /// The posts of entry `i`'s conversation, oldest first, the person's
    /// own too; `i` alone when it is no post.
    pub(in crate::tui) fn thread(&self, i: usize) -> Vec<usize> {
        let roots = self.threads();
        match roots.get(i).copied().flatten() {
            Some(r) => (0..roots.len()).filter(|&j| roots[j] == Some(r)).collect(),
            None => vec![i],
        }
    }

    /// A post's click in the inbox: the inbox closes, the stream shows the
    /// post (everything, if a filter hid it) and it counts as read.
    pub(in crate::tui) fn goto(&mut self, i: usize) {
        self.panel = None;
        if !self.visible(&self.entries[i]) {
            self.filter = Filter::All;
        }
        self.unread.retain(|&u| u != i);
        self.inbox_changed();
    }

    /// What /copy offers, newest first: the stream's last COPY_SHOWN
    /// messages and shell commands, each followed by the code blocks, links
    /// and commit shas in it; each its id, icon, label and the text copied.
    pub(in crate::tui) fn copy_rows(&self) -> Vec<(String, &'static str, String, String)> {
        let mut rows = Vec::new();
        let said = (0..self.entries.len()).rev().filter(|&i| self.visible(&self.entries[i])).filter_map(|i| {
            let e = &self.entries[i];
            let text = match e.kind {
                Kind::Mine | Kind::Text => e.text.clone(),
                // a post's text after its kind: "[review] …"
                Kind::Post { .. } => e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b).to_owned(),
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
        use ui::PickerItem;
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
        let preview: Node<Msg> = match picked {
            // tern copies a click on it itself, with no OSC 52 permission
            Some((_, _, _, text)) => Node::from(ui::code(text.clone()).key("text")).prop("actions", serde_json::json!({"click": "copy", "dblclick": "copy"})),
            None => ui::empty("nothing to copy yet").key("none").into(),
        };
        ui::picker()
            .key("copy")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title("Copy".to_owned())
            .subtitle("Click the preview to copy it".to_owned())
            .icon("copy")
            .noun("rows")
            .items(items)
            .selected(picked.map(|r| r.0.clone()).unwrap_or_default())
            .on_select(|id| Msg::CopyPick(id.to_owned()))
            .on_activate(|id| Msg::Copy(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .child(preview)
            .into()
    }

    /// A member picked in the Context picker; with `ask` its /context is
    /// asked, unless one already waits; its reply comes once its turn ends.
    pub(in crate::tui) fn pick_context(&mut self, name: &str, ask: bool) {
        self.context_pick = name.to_owned();
        let Some(a) = self.agents.iter_mut().find(|a| !a.removed && a.name == name) else {
            return;
        };
        if !ask || !a.harness.features().context || a.context_waits() {
            return;
        }
        if let Err(e) = a.ask_context() {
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
                item.mark = Some(serde_json::json!({"text": a.name, "seed": a.name}));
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
        ui::picker()
            .key("context")
            // collab.css closes it with an X, as Branch
            .role("collab.context")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title("Context".to_owned())
            .icon("gauge")
            .noun("members")
            .items(items)
            .selected(picked.map(|a| a.name.clone()).unwrap_or_default())
            .on_select(|id| Msg::ContextPick(id.to_owned()))
            .on_activate(|id| Msg::ContextAsk(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .child(ui::col().key("preview").gap("md").children(preview))
            .into()
    }
}
