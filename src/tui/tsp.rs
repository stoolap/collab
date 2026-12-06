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

//! In tern (unless COLLAB_TSP=0): the stream drawn as a Tern Surface Protocol
//! chat (posts as messages, tool calls as tool cards) over tern's own
//! composer. Keys go to the same `App::key` as on the ratatui screen.

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tern_sdk::ui::{self, Side, Span, Tone, View};
use tern_sdk::{Input, Key, Node, Options, Session, SurfaceOptions, wire::RevealAt, wire::feature};

use super::{App, AskState, Ev, Filter, Kind, Mark, Panel, ToolState, activity, board_item, cut, part_of, poll_item, stale};
use crate::agents::{Agent, Job, Status};

mod cards;
mod text;
use cards::*;
use text::*;
// the terminal's Help panel lists tern's keys, its tool cards read calls as tern's
pub(super) use cards::{EDIT_LINES, KEYS, ToolLine, diff_hunks, input, loud, notice_note, notice_parts, output, tool_line};
// the TUI's tray reads a member's cache and a shell's output as tern's
pub(super) use cards::{cache_state, job_ref, tail};
pub(super) use text::{closing, done_task, measure, presence, shot_of};
// the TUI's Diff, Plan and Branch panels read their rows as tern's do
pub(super) use text::{commit_parts, patch_rows, plan_rows, pr_title, short_age};
pub(super) use text::{subject, task_named};

/// How many of the last entries the transcript holds.
const SHOWN: usize = 300;
/// How many of a member's entries its sheet holds.
pub(super) const MEMBER_SHOWN: usize = 60;
/// How many commits the Branch picker lists before its "N more".
pub(super) const COMMITS_SHOWN: usize = 5;
/// How many of the stream's latest messages /copy lists.
const COPY_SHOWN: usize = 20;
/// The composer's id: `dock` region, key `ed`.
const EDITOR: &str = "dock.line.ed";
/// The reply under a post read in My messages.
const REPLY: &str = "layer.inbox.reply";
/// The why under a poll's options, over the composer.
const WHY: &str = "dock.ballot.why";
/// The / and @ list's id: its items are `{LIST}.{n}`.
const LIST: &str = "layer.ac.sel.list";
/// The field of a note on a line of the Diff panel.
const NOTE: &str = "layer.diff.body.note";
/// The same in the Plan panel.
const PLAN_NOTE: &str = "layer.plan.body.note";
/// How tall the / and @ list grows at most.
const LIST_LINES: u32 = 8;
/// The Nerd Font envelope (nf-fa-envelope) before the person's messages.
const ENVELOPE: char = '\u{f0e0}';
/// The role of a post to the person, which collab's sheet marks.
const FOR_ME: &str = "collab.for-me";
/// collab's own sheet: the status strip is part of the screen (no band, the
/// body's 14px rather than the kit's 11.5px), and a post to the person has
/// a bar in the warning color down its body, as the ratatui screen has; the
/// calls in a tray card's closer look scroll in its fixed height, not clipped;
/// a queued post's "waits for" keeps its width, at the row's end; the bar's
/// segs sized for that 14px, so a hover's background has room;
/// the task pill flush with the tray's right edge, not 42px short of it as
/// tern sets it. In a pane 130 columns (~1040px) or wider the bar (role
/// `collab.beside`) takes no row of its own: its segs sit at the
/// composer's left and right, low by its bottom edge, each side kept to the
/// room beside the composer (a long seg ends in "…", another goes up a
/// line). It is placed against tern's own positioned box round the dock,
/// which collab's sheet cannot name. A narrower pane keeps the row; the
/// pane's width, not the window's, which @media reads. A rule a line, in
/// collab.css.
const SHEET: &str = include_str!("collab.css");
/// collab's mark on the first screen: three members, overlapping; its
/// classes are the ones tern animates on omp's welcome.
const LOGO: &str = include_str!("logo.svg");
/// The working spinner: the bloom in pixels, lit from the centre out (semih #4928 #4936).
const SPIN: &str = include_str!("spin.svg");
/// How many of a member's last tool calls its closer look in the tray shows.
pub(super) const PEEK_CALLS: usize = 8;
/// How many of a background shell's last lines its closer look shows; it
/// scrolls.
const JOB_LINES: usize = 200;
/// How many of a member's latest tool calls the Work Tape shows.
const TAPE_SPANS: usize = 200;
/// How many of collab's last task notices the Tape's task lanes read.
const TAPE_FLOW: i64 = 400;
/// How many tasks the Tape shows a lane for, the latest.
const TAPE_TASKS: usize = 12;

/// A lane of the Work Tape: its ref (a member's name, "task N"), the name
/// it shows, whether a member's, its state as tern's lanes have it, what
/// its row says beside the name, and its spans, oldest first.
pub(super) struct TapeLane {
    pub(super) key: String,
    pub(super) name: String,
    pub(super) member: bool,
    pub(super) status: &'static str,
    pub(super) meta: String,
    pub(super) spans: Vec<TapeSpan>,
}

/// A span of a lane: from `t0` to `t1` (ms since the epoch; open while it
/// runs), "run", "ok" or "err", its label; a call's tool and the file it
/// read or edited.
pub(super) struct TapeSpan {
    pub(super) key: usize,
    pub(super) t0: u64,
    pub(super) t1: Option<u64>,
    pub(super) state: &'static str,
    pub(super) label: String,
    pub(super) tool: Option<String>,
    pub(super) file: Option<String>,
}

/// Slots of the stream's time ("20:10"), each with every member's count.
type Slots = Vec<(String, Vec<u32>)>;

/// A task's way to the main checkout on the Tape: its owner, its stages
/// (label, start, end once over, failed), and how it ended.
#[derive(Debug, Default, PartialEq)]
struct TaskLane {
    id: i64,
    owner: String,
    stages: Vec<(String, i64, Option<i64>, bool)>,
    merged: bool,
    dropped: bool,
}

impl TaskLane {
    /// Ends the stage it is in, named again when `label` says how it went.
    fn end(&mut self, at: i64, failed: bool, label: Option<String>) {
        if let Some(s) = self.stages.last_mut().filter(|s| s.2.is_none()) {
            s.2 = Some(at);
            s.3 = failed;
            if let Some(l) = label {
                s.0 = l;
            }
        }
    }

    fn begin(&mut self, label: String, at: i64) {
        self.stages.push((label, at, None, false));
    }
}

/// The tasks' lanes from collab's notices, oldest first: the owner works
/// (claim, or a send-back, to done), the check runs (done to its result),
/// the reviewer reads (check to approval), the branch waits (approval to
/// its merge). A failed check or a send-back fails its stage. Whose, which
/// task and which step each is, is read from what it is about; from its
/// text when it is from before collab kept that.
fn task_lanes(flow: &[(String, String, i64, crate::hub::About)]) -> Vec<TaskLane> {
    let mut lanes: Vec<TaskLane> = Vec::new();
    let first = |body: &str, about: &crate::hub::About| {
        about.actor.clone().unwrap_or_else(|| body.split_whitespace().next().unwrap_or_default().trim_start_matches('@').to_owned())
    };
    for (kind, body, at, about) in flow {
        let at = *at;
        let step = about.step.as_deref().unwrap_or_else(|| step_said(kind, body));
        if kind == "merge" {
            // the owner's approved tasks are what its branch brought; a merge
            // that failed brought none
            if step != "merge.ok" {
                continue;
            }
            let Some(owner) = about.actor.as_deref().or_else(|| body.strip_prefix("merged collab/").and_then(|r| r.split(' ').next())) else { continue };
            for l in lanes.iter_mut().filter(|l| l.owner == owner && l.stages.last().is_some_and(|s| s.2.is_none() && s.0 == "waits for merge")) {
                l.end(at, false, Some("merged".into()));
                l.merged = true;
            }
            continue;
        }
        let Some(id) = about.task.or_else(|| {
            body.lines()
                .next()
                .and_then(|l| l.split_once(" task "))
                .and_then(|(_, r)| r[..r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len())].parse().ok())
        }) else {
            continue;
        };
        let ix = match lanes.iter().position(|l| l.id == id) {
            Some(ix) => ix,
            None => {
                lanes.push(TaskLane { id, ..Default::default() });
                lanes.len() - 1
            }
        };
        let l = &mut lanes[ix];
        match step {
            "claim" => {
                l.owner = first(body, about);
                l.begin(format!("@{} works on it", l.owner), at);
            }
            // a check runs first; with none its reviewer reads it now; alone,
            // it is approved
            "done.check" | "done.review" | "done.alone" => {
                l.owner = first(body, about);
                l.end(at, false, None);
                l.begin(
                    if step == "done.check" {
                        "check"
                    } else if step == "done.review" {
                        "review"
                    } else {
                        "waits for merge"
                    }
                    .into(),
                    at,
                );
            }
            // a rebase's check: the approval holds
            "check.carry" => {
                l.end(at, false, None);
                l.begin("waits for merge".into(), at);
            }
            // its reviewer reads it now; alone, it is approved. A check whose
            // stage is over (an alone done from before steps) changes none
            "check.pass" | "check.alone" => {
                if l.stages.last().is_some_and(|s| s.2.is_none() && s.0 == "check") {
                    l.end(at, false, None);
                    l.begin(if step == "check.pass" { "review" } else { "waits for merge" }.into(), at);
                }
            }
            "check.fail" => {
                l.end(at, true, Some("check failed".into()));
                l.begin(format!("@{} fixes it", l.owner), at);
            }
            "review.approve" => {
                l.end(at, false, Some(format!("@{} approved it", first(body, about))));
                l.begin("waits for merge".into(), at);
            }
            "review.back" => {
                // collab sends back a failed check
                let by = first(body, about);
                let label = if by == crate::hub::SYSTEM { "check failed".to_owned() } else { format!("@{by} sent it back") };
                l.end(at, true, Some(label));
                l.begin(format!("@{} fixes it", l.owner), at);
            }
            "drop.drop" | "drop.give" => {
                l.end(at, true, None);
                l.dropped = step == "drop.drop";
            }
            // a review handed to another member is still in review
            _ => {}
        }
    }
    lanes
}

/// A flow notice's step from its text, for one from before collab kept it.
fn step_said(kind: &str, body: &str) -> &'static str {
    match kind {
        "claim" => "claim",
        "merge" if body.starts_with("merged ") => "merge.ok",
        "merge" => "merge.fail",
        "done" => {
            // What collab says comes after the member's note, "(…); @bob
            // reviews it", which may itself say "@x reviews it"; with no
            // note its first "; " is collab's, as one done again goes on
            // "(it was approved at x; only …)"
            let said = body.split("\n- accept:").next().unwrap_or_default();
            let said = said.rsplit_once("); ").or_else(|| said.split_once("; ")).map_or("", |(_, s)| s);
            match said {
                s if s.starts_with('@') && s.contains(" reviews it once its check passes") => "done.check",
                s if s.starts_with('@') && s.contains(" reviews it") => "done.review",
                _ => "done.alone",
            }
        }
        "check" if body.starts_with('✓') && body.contains("approval carries over") => "check.carry",
        "check" if body.starts_with('✓') => "check.pass",
        "check" => "check.fail",
        "review" if body.contains(" approved task ") => "review.approve",
        "review" => "review.back",
        _ if body.contains(" dropped task ") => "drop.drop",
        _ => "drop.give",
    }
}

// Debug: a button's use is counted by its variant's name
#[derive(Clone, Debug)]
pub(super) enum Msg {
    /// tern submits text into the composer.
    Send(String),
    /// Native editing: UTF-16 `[from, to)` becomes the text, the caret goes
    /// to the cursor; the last is the text's length tern saw.
    Edit(usize, usize, String, usize, usize),
    /// The same in a poll card's why field: offsets past "/vote N n ".
    WhyEdit(usize, usize, String, usize, usize),
    /// The composer's Stop: every member at work stops.
    StopAll,
    /// The composer's send key: what is written goes.
    Submit,
    /// A click asked for the keys.
    Focus,
    /// A button of the permission ask: the ask's entry, allow, and whether always.
    Answer(usize, bool, bool),
    /// A member's card in the tray: its stream, or everything again.
    Open(String),
    /// Stop turn in a member card's menu, or Stop on a background shell's
    /// (its ref, name/id).
    Stop(String),
    /// Steer in a member card's menu: "!@name " in the composer, to cut in.
    Steer(String),
    /// A chip over the composer: what a member thinks the person writes
    /// next, "@name text", put in the composer to edit and send.
    Suggest(String),
    /// Steer on a queued post: the members it waits for stop their turns,
    /// so it reaches them now, as `!@name` does.
    SteerQueued(Vec<String>),
    /// Cancel on a queued post: it is taken back.
    CancelQueued(i64),
    /// The tray's Tape button (true) or the Tape's Esc (false).
    Tape(bool),
    /// A click on a tray card: its closer look in the tray; empty closes it.
    Peek(String),
    /// A lane of the Tape: that member's stream, the Tape closed.
    Thread(String),
    /// A click outside the Ctrl+T or Ctrl+O sheet: it closes.
    ClosePanel,
    /// A click on the filter's seg: the whole stream again.
    ShowAll,
    /// A click on an item of the / or @ list: it is picked, as by ↑↓.
    Pick(usize),
    /// A click on the restart seg of a new build: /restart.
    Restart,
    /// A click on the Paused seg: /resume.
    Resume,
    /// Retry on a member's failed turn (its entry): it is told to go on.
    Retry(usize),
    /// A click on the bell seg: the person's inbox opens, or closes.
    Inbox,
    /// A click on the keys seg: the keys and commands open, or close.
    Keys,
    /// A click on the $ seg: what the group spent opens, or closes.
    Spend,
    /// A post in the inbox: the stream shows it, the inbox closed.
    Goto(usize),
    /// A tool card or run opened (true) or closed: an old one carries its
    /// output from its first opening.
    Unfold(usize, bool),
    /// A row of My messages: its post whole in the sheet; none, the list.
    Read(Option<usize>),
    /// An option of a poll card: the poll, the option's number.
    Vote(i64, String),
    /// A poll card's Vote: sends the composer's /vote once it has the why.
    Cast,
    /// A poll card's ×: the card goes, its seg stays.
    Later(i64),
    /// An option clicked on the TUI's poll card: the poll, the option's
    /// number; it votes at once.
    Poll(i64, usize),
    /// A poll's seg in the footer bar: its card over the composer, before
    /// any other's, and its post in the stream.
    Ballot(i64),
    /// Approve or Send back on a review card: the task, "ok" or "back".
    Review(i64, String),
    /// Diff on a done notice in review: its change in the Diff panel.
    Diff(i64),
    /// A file in the Diff panel's list: its patch shown.
    DiffFile(usize),
    /// A line of a task's diff (its row in the file's patch): a note on it
    /// is written.
    DiffLine(usize),
    /// A click on the composer's branch seg: the Branch panel opens, or
    /// closes.
    Branch,
    /// A row picked in the Branch picker: a member's branch, a commit or a
    /// pull request, shown in its preview.
    BranchPick(String),
    /// The Branch picker's Merge: the picked branch that waits for it.
    BranchMerge,
    /// A row picked in the /copy picker, shown in its preview.
    CopyPick(String),
    /// A member picked in the Context picker: its /context is asked when
    /// no table of it is saved.
    ContextPick(String),
    /// A member taken in the Context picker (Enter, a click): its
    /// /context is asked again.
    ContextAsk(String),
    /// A row of the /copy picker taken: its text goes to the clipboard.
    Copy(String),
    /// A row picked in the /rewind picker, shown in its preview.
    RewindPick(String),
    /// A row of the /rewind picker taken: the member goes back to before it.
    Rewind(String),
    /// A model of the /model picker taken: its member switches to it.
    Model(String),
    /// A level of the /effort picker taken: its member thinks at it.
    Effort(String),
    /// The Members seg's click: the Members window, opened or closed.
    Members,
    /// A member picked in the Members window's rail, by name.
    Crew(String),
    /// A model picked in the Members window, for the member at the index.
    SetModel(usize, String),
    /// An effort chip picked in the Members window, for the member at the index.
    SetEffort(usize, String),
    /// Review on a plan post (its entry): the Plan panel opens on it.
    Plan(usize),
    /// Approve on a plan post (its entry): approved as it is, unopened.
    PlanApprove(usize),
    /// A row of the Plan panel clicked: a note is written on it.
    PlanLine(usize),
    /// The Plan panel's Approve (true) or Send back: its notes go to the
    /// plan's author as one post.
    PlanVerdict(bool),
}

/// The name a click's use is counted by: the command's it does ("$" for
/// Spend), else its variant's ("Peek"); none for typing, sending and the
/// caret, nor for a click that writes a command to send or picks in a
/// command's picker: that command is counted once, as it is sent.
pub(super) fn button(m: &Msg) -> Option<String> {
    let command = match m {
        Msg::Spend => "$",
        Msg::Restart => "/restart",
        Msg::Resume => "/resume",
        Msg::StopAll => "/stop",
        Msg::Cast => "/vote",
        Msg::BranchMerge => "/merge",
        _ => "",
    };
    if !command.is_empty() {
        return Some(command.to_owned());
    }
    if matches!(
        m,
        Msg::Send(_)
            | Msg::Edit(..)
            | Msg::WhyEdit(..)
            | Msg::Submit
            | Msg::Focus
            | Msg::Review(..)
            | Msg::Model(_)
            | Msg::Effort(_)
            | Msg::Rewind(_)
            | Msg::Copy(_)
    ) {
        return None;
    }
    let name = format!("{m:?}");
    Some(name.split('(').next().unwrap_or(&name).to_owned())
}

/// A session when collab runs in tern; none otherwise, or with COLLAB_TSP=0,
/// which keeps the ratatui screen there for a test.
pub(super) fn connect() -> Option<Session<Msg>> {
    if std::env::var_os("COLLAB_TSP").is_some_and(|v| v == "0") {
        return None;
    }
    Session::connect(Options::new().app("collab").version(env!("CARGO_PKG_VERSION")).feature(feature::SEND).feature(feature::EDIT).feature("tray"))
        .ok()
        .flatten()
}

/// What a button's message asks of the screen beside the app's state: a
/// field to have the keys now, or after the next frame, an entry to scroll
/// to, the OSC 52 sequence that puts text on the clipboard.
#[derive(Default)]
pub(super) struct Effect {
    pub(super) focus: Option<&'static str>,
    pub(super) caret: Option<&'static str>,
    pub(super) reveal: Option<usize>,
    pub(super) copy: Option<String>,
}

impl App {
    /// A button's message, from a tern click or a terminal one: the app's
    /// state changes, and what the screen must do comes back.
    pub(super) fn on_msg(&mut self, m: Msg) -> Effect {
        let mut fx = Effect::default();
        match m {
            Msg::Inbox => {
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Inbox)).then_some((Panel::Inbox, 0));
            }
            Msg::Members => {
                // the terminal's on the model the member runs on, as Ctrl+O
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Members)).then_some((Panel::Members, self.members_at()));
            }
            Msg::Keys => {
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Keys)).then_some((Panel::Keys, 0));
            }
            Msg::Spend => {
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Spend)).then_some((Panel::Spend, 0));
            }
            Msg::Goto(i) => {
                self.goto(i);
                fx.reveal = Some(i);
            }
            // kept once opened: a run's toggle does not say which of its
            // lines closed, so another may still be open
            // the terminal draws the fold itself: its card closes again
            Msg::Unfold(i, open) => {
                if open && !self.opened.contains(&i) {
                    self.opened.push(i);
                } else if !open && !self.tern {
                    self.opened.retain(|&o| o != i);
                }
            }
            Msg::Later(id) => {
                self.put_off.insert(id);
            }
            Msg::Poll(id, n) => self.poll_pick(id, n),
            Msg::Ballot(id) => {
                let i = self.bring(id);
                self.goto(i);
                fx.reveal = Some(i);
            }
            Msg::Read(i) => {
                self.read(i);
                // the terminal's from its newest line, or its list's first row
                if let Some((Panel::Inbox, scroll)) = &mut self.panel {
                    *scroll = 0;
                }
                // a post opened: its reply has the keys; back, the composer
                fx.caret = Some(if i.is_some() { REPLY } else { EDITOR });
            }
            // with a vote's why in its card, the composer shows none
            // and sending is Vote, not the TUI's /vote
            Msg::Send(_) | Msg::Submit if self.why_open() => {
                self.cast();
            }
            Msg::Send(text) => {
                self.input.set(text);
                self.key(KeyEvent::from(KeyCode::Enter));
            }
            // a click placing the caret, or a selection typed over; one
            // measured on text that has changed since is stale
            Msg::Edit(from, to, text, cursor, len) => {
                if len == self.input.text().encode_utf16().count() {
                    // a Backspace into a reference ("pr://1364") takes it whole
                    let (from, to, cursor) = match text.is_empty() {
                        true => {
                            let (f, t) = super::refs::whole(self.input.text(), from, to);
                            (f, t, f)
                        }
                        false => (from, to, cursor),
                    };
                    self.input.edit(from, to, &text, cursor);
                }
            }
            Msg::WhyEdit(from, to, text, cursor, len) => {
                if let Some((_, b)) = self.voting() {
                    let p = self.input.text()[..b].encode_utf16().count();
                    if len + p == self.input.text().encode_utf16().count() {
                        self.input.edit(from + p, to + p, &text, cursor + p);
                    }
                }
            }
            Msg::Focus => fx.focus = Some(EDITOR),
            // a click answers the ask it was drawn for, not one that took its place
            Msg::Answer(i, allow, always) => {
                if self.asks.front() == Some(&i) {
                    self.answer(allow, always);
                }
            }
            Msg::Open(name) => self.open(&name),
            Msg::Stop(r) => self.stop(r),
            Msg::SteerQueued(names) => self.interrupt(&names),
            Msg::CancelQueued(id) => self.unsend(id),
            Msg::Steer(name) => {
                self.input.set(format!("!@{name} "));
                fx.focus = Some(EDITOR);
            }
            Msg::Suggest(g) => {
                self.ghosts.retain(|o| *o != g);
                // a reply names its member itself
                let (text, at) = match self.replying().map(|e| format!("@{} ", e.who)) {
                    Some(who) => (g.strip_prefix(&who).unwrap_or(&g).to_owned(), REPLY),
                    None => (g, EDITOR),
                };
                self.input.set(text);
                fx.focus = Some(at);
            }
            Msg::Tape(on) => self.tape = on,
            Msg::Peek(name) => self.peek = Some(name).filter(|n| !n.is_empty()),
            Msg::Thread(name) => {
                self.tape = false;
                if let Some(i) = crate::agents::find(&self.agents, &name) {
                    self.filter = Filter::Agent(i);
                }
            }
            Msg::ClosePanel => {
                self.panel = None;
            }
            Msg::StopAll => self.interrupt(&["all".to_owned()]),
            Msg::Submit => self.key(KeyEvent::from(KeyCode::Enter)),
            Msg::ShowAll => self.filter = Filter::All,
            // a click takes the item, as Tab takes the picked one
            Msg::Pick(n) => {
                self.pick = n;
                self.key(KeyEvent::from(KeyCode::Tab));
                fx.focus = Some(EDITOR);
            }
            Msg::Restart => self.restart(),
            Msg::Resume => self.pause(false),
            Msg::Retry(ix) => self.retry(ix),
            // the pick goes to the composer, where the person writes why
            Msg::Vote(id, n) => {
                // a why written already stays with the new pick
                let why = self.voting().map(|(_, b)| self.input.text()[b..].to_owned()).unwrap_or_default();
                self.input.set(format!("/vote {id} {n} {why}"));
                fx.focus = Some(WHY);
            }
            // Vote votes the pick; with none it waits in the composer
            Msg::Cast => {
                if !self.cast() {
                    fx.focus = Some(EDITOR);
                }
            }
            // as a vote: the person writes the note in the composer
            Msg::Review(id, verdict) => {
                // a note half written is dropped first, not over the command
                self.drop_note();
                self.input.set(format!("/review {id} {verdict} "));
                // from the Diff panel too: it closes for the note
                self.panel = None;
                fx.focus = Some(EDITOR);
            }
            Msg::Diff(id) => self.open_diff(id),
            Msg::DiffFile(n) => {
                self.drop_note();
                if let Some(d) = &mut self.diff {
                    d.3 = n;
                }
                // the terminal's from the file's first line, as ←→
                if let Some((Panel::Diff, row)) = &mut self.panel {
                    *row = 0;
                }
            }
            Msg::DiffLine(row) => {
                self.note_on(row);
                if self.noting.is_some() {
                    fx.caret = Some(NOTE);
                }
            }
            Msg::Model(m) => {
                if let Some((Panel::Model(i), _)) = self.panel
                    && super::MODELS.contains(&m.as_str())
                {
                    self.panel = None;
                    self.set_model(i, &m);
                }
            }
            Msg::Effort(e) => {
                if let Some((Panel::Effort(i), _)) = self.panel
                    && super::EFFORTS.contains(&e.as_str())
                {
                    self.panel = None;
                    self.set_effort(i, &e);
                }
            }
            // the terminal's window on the member's model, as Tab
            Msg::Crew(name) => {
                self.crew = Some(name);
                let to = self.members_at();
                if let Some((Panel::Members, at)) = &mut self.panel {
                    *at = to;
                }
            }
            // a click on the one it is on already switches nothing
            Msg::SetModel(i, m) => {
                if i < self.agents.len() && super::MODELS.contains(&m.as_str()) && self.agents[i].model.as_deref().unwrap_or("default") != m {
                    self.set_model(i, &m);
                }
                if let (Some((Panel::Members, at)), false) = (&mut self.panel, self.tern) {
                    *at = super::MODELS.iter().position(|x| *x == m).unwrap_or(0) as u16;
                }
            }
            Msg::SetEffort(i, e) => {
                if i < self.agents.len() && super::EFFORTS.contains(&e.as_str()) && self.agents[i].effort.as_deref().unwrap_or("default") != e {
                    self.set_effort(i, &e);
                }
            }
            Msg::Plan(i) => self.open_plan(i),
            // with any notes already written on it
            Msg::PlanApprove(i) => {
                self.open_plan(i);
                self.plan_verdict(true);
            }
            Msg::PlanLine(row) => {
                self.note_at(row);
                fx.caret = Some(PLAN_NOTE);
            }
            Msg::PlanVerdict(ok) => self.plan_verdict(ok),
            Msg::Branch => self.open_branch(),
            // the terminal's change from its top, as ↑↓ leave it
            Msg::BranchPick(id) => {
                self.pick_branch_row(&id);
                if let Some((Panel::Branch, scroll)) = &mut self.panel {
                    *scroll = 0;
                }
            }
            Msg::CopyPick(id) => {
                self.copy_pick = id;
                if let Some((Panel::Copy, scroll)) = &mut self.panel {
                    *scroll = 0;
                }
            }
            Msg::ContextPick(name) => {
                let ask = !self.usages.contains_key(&name);
                self.pick_context(&name, ask);
            }
            Msg::ContextAsk(name) => self.pick_context(&name, true),
            Msg::RewindPick(id) => self.rewind_pick = id,
            Msg::Rewind(id) => {
                if let (Some((Panel::Rewind(i), _)), Ok(k)) = (self.panel, id.parse::<usize>())
                    && k < self.agents[i].turns.len()
                {
                    self.panel = None;
                    self.rewind_to(i, k);
                }
            }
            Msg::Copy(id) => {
                if let Some(text) = self.copy_rows().into_iter().find(|r| r.0 == id).map(|r| r.3) {
                    fx.copy = Some(osc52(&text));
                    self.copied = Some((self.copied.as_ref().map_or(1, |c| c.0 + 1), text));
                    self.panel = None;
                }
            }
            Msg::BranchMerge => {
                if let Some(name) = self.branch_pick.strip_prefix("m:").map(str::to_owned) {
                    self.merge(&format!("@{name}"));
                    self.panel = None;
                }
            }
        }
        fx
    }

    pub(super) fn run_tsp(&mut self, mut s: Session<Msg>, rx: Receiver<Ev>) -> io::Result<()> {
        self.tern = true;
        let sf =
            s.open(SurfaceOptions::inline().title(self.opts.name.clone().unwrap_or_else(|| "collab".into())).role("omp.session")).map_err(io::Error::other)?;
        // the hub's and the members' events wake the wait for keys
        let waker = s.waker();
        // and a quiet group's screen is drawn again each 30 s, for what
        // counts time on it (an idle member's cache)
        let wait = Some(if waker.is_some() { Duration::from_secs(30) } else { Duration::from_millis(200) });
        let (tx, events) = mpsc::channel();
        thread::spawn(move || {
            for ev in rx {
                if tx.send(ev).is_err() {
                    break;
                }
                if let Some(w) = &waker {
                    w.wake();
                }
            }
        });
        // the status strip is part of the screen: no band of its own, the
        // body's text size rather than the kit's 11.5 px
        s.stylesheet(sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
        s.focus(sf, Some(EDITOR)).map_err(io::Error::other)?;
        self.retitle();
        self.logo = s.blob(LOGO.as_bytes().to_vec(), Some("image/svg+xml")).ok();
        self.spin = s.blob(SPIN.as_bytes().to_vec(), Some("image/svg+xml")).ok();
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), String::new());
        // a message for the person to scroll to, once the frame holds it
        let mut reveal: Option<usize> = None;
        // a field to have the keys once tern has it: after the render
        let mut caret: Option<&str> = None;
        // how many entries were looked at for a done's png
        let mut scanned = 0;
        while !self.quit {
            self.publish();
            self.program_status(&mut status, &mut scratch);
            if status != reported {
                let _ = s.write_raw(status.as_bytes());
                std::mem::swap(&mut status, &mut reported);
            }
            // the Diff sheet closed, however: its change is not kept;
            // the Branch picker's preview keeps its picked row's
            if !matches!(self.panel, Some((Panel::Diff | Panel::Branch, _))) {
                self.diff = None;
            }
            // a note half written goes with the Diff or Plan panel, the draft back
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            if !matches!(self.panel, Some((Panel::Branch, _))) {
                self.log = None;
            }
            // the pane's width in columns, kept up by tern's resize events:
            // its cell size is in device pixels (twice as many on a Retina
            // screen), the columns are not; 130 are ~1040px at tern's 8px
            // cell, and a bigger font's wide pane has fewer
            self.wide = s.caps().cols >= 130;
            // My messages opens on its list again
            if !matches!(self.panel, Some((Panel::Inbox, _))) && self.reading.take().is_some() {
                self.left_post();
            }
            // a done's png goes to tern once, as the blob its card shows;
            // looked for only when entries came
            // the oldest half dropped (push): the last SHOWN again
            if self.entries.len() < scanned {
                scanned = 0;
            }
            let new = self.entries.len() - scanned;
            scanned = self.entries.len();
            for e in self.entries.iter().rev().take(new.min(SHOWN)) {
                if let Some(path) = shot_of(e)
                    && !self.shots.contains_key(path)
                {
                    let blob = std::fs::read(path).ok().and_then(|d| {
                        let (w, h) = png_size(&d)?;
                        Some((s.blob(d, Some("image/png")).ok()?, w, h))
                    });
                    self.shots.insert(path.to_owned(), blob);
                }
            }
            s.render(sf, self.view()).map_err(io::Error::other)?;
            if let Some(i) = reveal.take() {
                s.reveal(sf, &format!("main.{i}"), RevealAt::Start).map_err(io::Error::other)?;
            }
            if let Some(id) = caret.take() {
                s.focus(sf, Some(id)).map_err(io::Error::other)?;
            }
            let input = s.next(wait);
            // a button of the person's, counted; typing and sending are not
            if let Ok(Some(Input::Msg(m, _))) = &input
                && let Some(name) = button(m)
            {
                self.used(&name);
            }
            match input {
                // Cmd+A selects the composer's text: tern leaves selecting
                // to the app, as stoolap-tern does it; not the
                // reply's or a vote's why, which show only part of the text
                Ok(Some(Input::Key(k))) if k.meta && k.name == "a" => {
                    if self.replying().is_none() && !self.why_open() {
                        self.input.select_all();
                    }
                }
                Ok(Some(Input::Key(k))) if k.name == "paste" => {
                    if self.input.take_all() {
                        self.input.clear();
                    }
                    self.handle(Ev::Paste(k.text.unwrap_or_default()));
                }
                Ok(Some(Input::Key(k))) => {
                    // a conversation left by Esc: its reply box goes, the composer has the keys
                    let reading = self.reading.is_some();
                    if let Some(k) = key_event(&k)
                        && !self.edit_queued(&k)
                        && !self.recall(&k)
                        && let Some(i) = self.tern_key(k)
                    {
                        reveal = Some(i);
                    }
                    if reading && self.reading.is_none() {
                        caret = Some(EDITOR);
                    }
                }
                Ok(Some(Input::Msg(m, _))) => {
                    let fx = self.on_msg(m);
                    // OSC 52, which tern puts on the clipboard as it lets programs
                    if let Some(osc) = &fx.copy {
                        s.write_raw(osc.as_bytes()).map_err(io::Error::other)?;
                    }
                    if let Some(id) = fx.focus {
                        s.focus(sf, Some(id)).map_err(io::Error::other)?;
                    }
                    reveal = fx.reveal.or(reveal);
                    caret = fx.caret.or(caret);
                }
                Ok(_) => {}
                Err(tern_sdk::Error::InputClosed) => break,
                Err(e) => return Err(io::Error::other(e)),
            }
            while let Ok(ev) = events.try_recv() {
                self.handle(ev);
            }
            self.restart_if_idle();
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.stale = stale(&self.paths.root);
                self.announce_update();
                self.branches = super::branches(&self.paths.root, &self.agents);
                self.refresh_git();
                self.retitle();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(Instant::now());
            }
        }
        let _ = s.write_raw(b"\x1b]7501;state=idle:app=collab\x1b\\");
        // tern acks the last frames late over ssh, after close's 50 ms
        // drain, and the shell prints them: read them here
        let _ = s.pump(Duration::from_millis(300));
        s.close().map_err(io::Error::other)
    }

    /// The transcript in `main`; the permission ask, the composer and the
    /// members' state in `dock`.
    fn view(&self) -> View<Msg> {
        let shown: Vec<usize> = (0..self.entries.len()).rev().filter(|&i| self.visible(&self.entries[i])).take(SHOWN).collect();
        // a message right after another of the same author's continues it
        let said = |i: usize| matches!(self.entries[i].kind, Kind::Mine | Kind::Post { .. } | Kind::Text);
        // the latest reply keeps its actions up
        let latest = shown.iter().copied().find(|&i| matches!(self.entries[i].kind, Kind::Post { .. } | Kind::Text));
        let mut prev: Option<usize> = None;
        let mut main: Vec<Node<Msg>> = Vec::new();
        let mut notices: Vec<usize> = Vec::new();
        let mut thoughts: Vec<usize> = Vec::new();
        for i in shown.into_iter().rev() {
            // a member's thoughts in a row are one rail, as omp's; its
            // tool calls between them fold into the run after it
            let e = &self.entries[i];
            if let Some(&t) = thoughts.first()
                && (e.kind != Kind::Thinking || e.agent != self.entries[t].agent)
            {
                main.push(self.thoughts(&thoughts));
                thoughts.clear();
            }
            if e.kind == Kind::Thinking {
                thoughts.push(i);
                prev = Some(i);
                continue;
            }
            // a run of collab's notices is one rail, a line each, as omp's
            // steps; one that asks the person for something
            // stays a card
            if self.entries[i].kind == Kind::Notice && !self.boxed(&self.entries[i]) {
                notices.push(i);
                if self.entries.get(i + 1).is_none_or(|n| n.kind != Kind::Notice || self.boxed(n) || !self.visible(n)) {
                    main.push(self.rail(&notices));
                    notices.clear();
                }
                prev = Some(i);
                continue;
            }
            let continued = said(i) && prev.is_some_and(|p| said(p) && self.entries[p].who == self.entries[i].who);
            prev = Some(i);
            main.push(self.node(i, continued, Some(i) == latest));
        }
        if !thoughts.is_empty() {
            main.push(self.thoughts(&thoughts));
        }
        let mut dock: Vec<Node<Msg>> = Vec::new();
        if let Some((i, head, sub, tone)) = self.toast() {
            dock.push(ui::node("toast").key(format!("toast{i}")).prop("text", head).prop("sub", sub).prop("tone", tone));
        }
        // what /copy put on the clipboard, its first line
        if let Some((n, text)) = &self.copied {
            let line = cut(text.lines().next().unwrap_or_default(), 60);
            dock.push(ui::node("toast").key(format!("copied{n}")).prop("text", "Copied").prop("sub", line).prop("tone", "success"));
        }
        if let Some(&i) = self.asks.front() {
            let e = &self.entries[i];
            // the asks behind it are counted, as the ratatui bar does
            let more = match self.asks.len() {
                0 | 1 => String::new(),
                n => format!("+{} more · ", n - 1),
            };
            dock.push(
                tool_card(&e.who, &e.text, "ask", 0, true)
                    .key("ask")
                    .prop("note", format!("{more}Ctrl+Y allow · Ctrl+A always, every member · Ctrl+N deny"))
                    .on_action("allow", Msg::Answer(i, true, false))
                    .on_action("always", Msg::Answer(i, true, true))
                    .on_action("deny", Msg::Answer(i, false, false)),
            );
        }
        // a poll the person has not voted on is over the composer, as
        // omp's ask, so the stream does not lose it; one at
        // a time, the oldest first, the rest in the footer bar; as wide as
        // the stream; a popup as omp's ask: one
        // raised box, its "Poll" tag, the options, the why, then Later and
        // Vote under a hairline
        let mut why_shown = false;
        if let Some((id, card, none)) = self.ballots().into_iter().find(|(id, ..)| !self.put_off.contains(id)) {
            let later = ui::button("Later").key("later").prop("title", "Put it off: its seg in the bar brings it back").on_click(Msg::Later(id));
            // under the options the why, in a field of its own, and Vote:
            // the composer's text after "/vote N n ", as the
            // reply's is (tern sends the keys, not which field has them)
            let text = self.input.text();
            let picked = self.voting().filter(|(v, _)| *v == id).map(|(_, b)| b);
            why_shown = picked.is_some();
            let (why, cursor) = match picked {
                Some(b) => (&text[b..], text[b..self.input.cursor().max(b)].encode_utf16().count()),
                None => ("", 0),
            };
            let field = ui::editor()
                .key("why")
                .role("collab.ballot.why")
                .text(why.to_owned())
                .cursor(cursor)
                // only None of these needs a why
                .placeholder(match picked {
                    None => "Pick an option first",
                    Some(_) if none => "Why none fits (needed)",
                    Some(_) => "Why (optional)",
                })
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .readonly(picked.is_none())
                .sendable(true)
                .on_send(|_| Msg::Cast)
                .on_edit(|e| Msg::WhyEdit(e.from, e.to, e.text.clone(), e.cursor, e.len));
            let vote = ui::button("Vote").key("vote").variant(ui::ButtonVariant::Primary).disabled(picked.is_none()).on_click(Msg::Cast);
            let foot = ui::row().key("foot").gap(ui::Gap::Sm).child(later).child(vote);
            let tag = ui::text("Poll").key("tag").role("collab.ballot.tag");
            dock.push(ui::col().key("ballot").role("collab.ballot").child(tag).child(card).child(field).child(foot).into());
        }
        // the Ctrl+T or Ctrl+O panel: a sheet at the right of the stream,
        // which stays in sight; a click outside it closes it, as Esc does.
        // The person's messages at the left, by their seg.
        let mut layer: Vec<Node<Msg>> = Vec::new();
        let sheet = |key: &str, head: &str, rows: Vec<Node<Msg>>| -> Node<Msg> {
            ui::overlay()
                .key(key.to_owned())
                .head(head.to_owned())
                .side(ui::OverlaySide::Right)
                .size(ui::OverlaySize::Md)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .children(rows)
                // after the rows: a slot is a last child
                .end(close_x())
                .into()
        };
        // My messages: a wide window in the middle, as Spend, to read and
        // write in; its head's end holds what it needs at hand
        let inbox = |rows: Vec<Node<Msg>>, end: Node<Msg>| -> Node<Msg> {
            ui::overlay()
                .key("inbox")
                .head("My messages")
                // one size, Branch's (collab.css), whether a list or a post
                .role("collab.inbox")
                .size(ui::OverlaySize::Lg)
                .modal(true)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .children(rows)
                .end(end)
                .into()
        };
        match self.panel {
            Some((Panel::Tasks, _)) => {
                let mut board = String::new();
                let _ = self.hub.board(&mut board);
                let mut rows: Vec<Node<Msg>> = Vec::new();
                if let Some(list) = self.checklist(&board, "full") {
                    rows.push(list);
                }
                rows.extend(
                    board
                        .lines()
                        .filter_map(poll_item)
                        .map(|(id, voted, question)| ui::md(format!("**poll {id}** · {voted} voted  \n{question}")).key(format!("poll{id}")).into()),
                );
                if rows.is_empty() {
                    rows.push(ui::text("no open tasks").key("none").into());
                }
                layer.push(sheet("board", "Tasks", rows));
            }
            Some((Panel::Members, _)) => layer.push(self.members_picker()),
            // one member: its row, then what it said and ran, following the
            // newest as it comes
            Some((Panel::Member(m), _)) => {
                let mut board = String::new();
                let _ = self.hub.board(&mut board);
                let a = &self.agents[m];
                let mut its: Vec<usize> = (0..self.entries.len())
                    .rev()
                    .filter(|&i| {
                        let e = &self.entries[i];
                        (e.agent == Some(m) || e.who == a.name) && !matches!(e.kind, Kind::Ask(_)) && e.under.is_empty()
                    })
                    .take(MEMBER_SHOWN)
                    .collect();
                its.reverse();
                let stream = ui::scroll().key("stream").prop("stick", "end").prop("grow", true).children(its.into_iter().map(|i| self.node(i, false, false)));
                let mut parts = vec![self.agent_row(a, &board)];
                parts.extend(a.init.as_ref().map(cards::session_row));
                parts.push(stream.into());
                layer.push(sheet("member", &format!("@{}", a.name), parts));
            }
            // a post read whole in the sheet: back to the list,
            // or to where it is in the stream
            Some((Panel::Inbox, _)) if let Some(i) = self.reading.filter(|&i| i < self.entries.len()) => {
                // its whole conversation, oldest first: what it answers and
                // the answers to it, the person's own at the other side
                let posts = self.conversation(i).into_iter().map(|(j, time, body)| {
                    let e = &self.entries[j];
                    let m = ui::message().key(j).prop("time", time).prop("chatPart", "reply").child(ui::md(body).key("t"));
                    // a plan is reviewed from here too, as from its card in
                    // the stream (semih #6282)
                    let plan = if e.text.starts_with("[plan] ") && e.post > 0 { Some(j) } else { self.approval_plan(e) };
                    let m = if let Some(p) = plan { m.child(self.plan_buttons(p)) } else { m };
                    // and a task that waits for their review
                    let m = match self.review_for_me(e).then(|| done_task(e)).flatten() {
                        Some(id) => m.child(self.review_buttons(id)),
                        None => m,
                    };
                    match e.kind {
                        Kind::Mine => m.prop("author", "you").prop("side", "end"),
                        _ => m
                            .prop("author", format!("@{}", e.who))
                            .prop("side", "start")
                            .avatar(ui::avatar(e.who.clone()).seed(e.who.clone()).size(ui::AvatarSize::Sm)),
                    }
                });
                let posts = ui::scroll().key("thread").prop("stick", "end").prop("grow", true).children(posts);
                // the reply answers its newest post not the person's
                let e = self.replying().unwrap_or(&self.entries[i]);
                // in the head, so a long post needs no scroll back up to them
                let nav = ui::row()
                    .key("nav")
                    .gap(ui::Gap::Sm)
                    .child(ui::button("← Back").key("back").size(ui::ButtonSize::Sm).on_click(Msg::Read(None)))
                    .child(ui::button("Show in stream").key("goto").size(ui::ButtonSize::Sm).on_click(Msg::Goto(i)))
                    .child(close_x().key("x"));
                // under it the reply, written in the composer's text: tern
                // sends the keys, not which field has them
                let text = self.input.text();
                let cursor: usize = text[..self.input.cursor()].chars().map(char::len_utf16).sum();
                let reply = ui::editor()
                    .key("reply")
                    .text(text.to_owned())
                    .cursor(cursor)
                    .placeholder(format!("Reply to @{}", e.who))
                    .variant(ui::InputVariant::Field)
                    .max_lines(8u32)
                    .sendable(true)
                    .on_send(|t| Msg::Send(t.to_owned()))
                    .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len));
                let mut parts = vec![posts.into()];
                // what that member thinks the person answers, a chip to take
                let theirs = format!("@{} ", e.who);
                if let Some(g) = self.ghosts.iter().find(|g| g.starts_with(&theirs))
                    && text.is_empty()
                {
                    let chip = ui::Suggestion::new(&g[theirs.len()..]).id(g.clone()).icon("sparkles");
                    parts.push(ui::suggestions().key("next").items(vec![chip]).on_activate(|g| Msg::Suggest(g.to_owned())).into());
                }
                parts.push(reply.into());
                layer.push(inbox(parts, nav.into()));
            }
            Some((Panel::Inbox, _)) => {
                // the posts to the person as a mail list: a row a post, newest first, who
                // and its kind, its first line, its time and "new" while
                // unread; a click shows it whole here
                let mine: Vec<Node<Msg>> = self
                    .inbox()
                    .into_iter()
                    .map(|(i, who, first, unread)| {
                        let e = &self.entries[i];
                        // unread with a dot, in bold and "new" in the seg's
                        // color, as a mail list's; read ones quiet
                        let (who, when) = match unread {
                            true => (
                                vec![ui::span("● ").style(ui::Token::Accent), ui::span(who).style(ui::Token::Strong)],
                                vec![ui::span("new").style(ui::Token::Warning), ui::span(format!(" · {}", e.at))],
                            ),
                            false => (vec![ui::span(who).style(ui::Token::Muted)], vec![ui::span(e.at.clone())]),
                        };
                        ui::item(who).key(i).detail(first).value(when).into()
                    })
                    .collect();
                let body: Node<Msg> = if mine.is_empty() {
                    ui::empty("Nothing for you yet").key("none").prop("icon", "inbox").text("Posts that mention you show here.").into()
                } else {
                    ui::list().key("posts").children(mine).on_select(|id| Msg::Read(id.rsplit('.').next().and_then(|n| n.parse().ok()))).into()
                };
                layer.push(inbox(vec![body], close_x().into()));
            }
            Some((Panel::Keys, _)) => layer.push(keys_panel(
                self.paths.data.join(crate::rules::FILE).display().to_string(),
                self.paths.data.join(crate::agents::ALLOWED).display().to_string(),
            )),
            Some((Panel::Diff, _)) => layer.extend(self.diff_panel()),
            Some((Panel::Branch, _)) => layer.push(self.branch_picker()),
            Some((Panel::Copy, _)) => layer.push(self.copy_picker()),
            Some((Panel::Rewind(i), _)) => layer.push(self.rewind_picker(i)),
            Some((Panel::Plan, _)) => layer.extend(self.plan_panel()),
            Some((Panel::Model(i), _)) => layer.push(self.model_picker(i)),
            Some((Panel::Effort(i), _)) => layer.push(self.effort_picker(i)),
            // a window of its own in the middle, as the Branch picker is,
            // not a sheet at the stream's side
            Some((Panel::Spend, _)) => layer.push(
                ui::overlay()
                    .key("spend")
                    .head("Spend")
                    .size(ui::OverlaySize::Lg)
                    .modal(true)
                    .prop("actions", serde_json::json!({"outside": "close"}))
                    .on_action("close", Msg::ClosePanel)
                    .children(self.spend())
                    .end(close_x())
                    .into(),
            ),
            // a subagent's steps, following the newest as they come; its
            // head the Agent call's: whose, which kind, what it was asked
            Some((Panel::Steps, _)) => {
                let mut its: Vec<usize> = (0..self.entries.len()).rev().filter(|&i| self.entries[i].under == self.steps).take(MEMBER_SHOWN).collect();
                its.reverse();
                let head = match self.entries.iter().rfind(|e| e.call == self.steps) {
                    Some(e) => {
                        let kind = e.sub.as_ref().map_or("", |(k, _)| k.as_str());
                        [format!("@{}", e.who), kind.to_owned(), tool_line(&e.text).target.to_owned()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ")
                    }
                    None => "Subagent".to_owned(),
                };
                let stream = ui::scroll().key("stream").prop("stick", "end").prop("grow", true).children(its.into_iter().map(|i| self.node(i, false, false)));
                layer.push(sheet("steps", &head, vec![stream.into()]));
            }
            Some((Panel::Context, _)) => layer.push(self.context_picker()),
            None => {}
        }
        // tern's composer, as omp builds it: the box is the col's role, the
        // / or @ list rises from the caret in it, the picked item selected
        // as ↑↓ move it
        let mut composer = ui::col().key("line").role("omp.editor");
        let list = self.list();
        if !list.is_empty() {
            let picked = format!("{LIST}.{}", self.pick.min(list.len() - 1));
            // Ctrl+R's words marked in each message it found, each on its
            // own: tern's filter marks the query as one run
            let words: Vec<&str> = if self.searching.is_some() { self.input.text().split_whitespace().collect() } else { Vec::new() };
            let items = list.into_iter().enumerate().map(|(n, (a, b))| ui::item(marked(&a, &words)).key(n).detail(b));
            let list = ui::list()
                .key("list")
                .selected(picked)
                .max_lines(LIST_LINES)
                .children(items)
                .on_select(|id| Msg::Pick(id.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)));
            layer.push(
                ui::overlay()
                    .key("ac")
                    .role("omp.autocomplete")
                    .prop("anchor", serde_json::json!({"caret": EDITOR}))
                    .prop("size", "md")
                    .child(ui::col().key("sel").role("omp.select").child(list))
                    .into(),
            );
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        // omp's activity row over the tray: while members work, a spinner,
        // the time since the first of them started and what each does; the
        // board's pill at its right (the task in work and how many are
        // done; a click opens the whole list)
        let mut activity = ui::row().key("activity").role("omp.hud.activity");
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        if let Some(since) = busy.iter().filter_map(|a| a.since).min() {
            // one line: tern's label clips at the end, and a command's own
            // line ends would break it
            let label = busy.iter().map(|a| format!("@{} {}", a.name, super::activity(a).replace('\n', " "))).collect::<Vec<_>>().join(" · ");
            // the spinner is collab's bloom in pixels (semih #4928 #4936); tern's ring
            // until the blob is there
            let spin: Node<Msg> = match &self.spin {
                Some(blob) => ui::image().blob(blob.clone()).w(18.0).h(18.0).alt("working").key("spin").role("collab.spin").into(),
                None => ui::spinner().key("spin").style(ui::SpinnerStyle::Orbit).into(),
            };
            let working = ui::row()
                .key("working")
                .role("omp.working")
                .child(spin)
                .child(ui::node("elapsed").key("time").prop("age", since.elapsed().as_millis() as u64))
                .child(ui::text("|").key("sep").role("omp.working.sep"))
                .child(ui::text(label).key("label").role("omp.working.label"));
            activity = activity.child(ui::col().key("status").role("omp.hud.status").child(working));
        }
        if let Some(hud) = self.checklist(&board, "hud").filter(|_| self.panel.is_none()) {
            activity = activity.child(hud.role("omp.hud.todo"));
        }
        // omp's progress rows over the activity: each check collab runs, and
        // for how long, where it was silent until it passed or failed
        let checks = self.hub.checks();
        if !checks.is_empty() {
            let rows = checks.into_iter().map(|(id, at)| -> Node<Msg> {
                ui::row()
                    .key(format!("c{id}"))
                    .role("omp.hud.progress")
                    .prop("justify", "end")
                    .prop("gap", "sm")
                    .prop("align", "center")
                    .child(ui::text(ui::span(format!("check · task {id}")).style(ui::Token::Dim)).key("label").prop("wrap", "none"))
                    .child(ui::progress().key("bar").prop("value", serde_json::Value::Null).prop("max", serde_json::json!({"w": "18ch"})))
                    .child(ui::node("elapsed").key("time").prop("age", at.elapsed().as_millis() as u64).prop("format", "short"))
                    .into()
            });
            dock.push(ui::col().key("checks").role("collab.checks").children(rows).into());
        }
        // the members as tern's tray joined to the composer, under its
        // status row
        dock.push(activity.into());
        // omp's queue: the person's posts a member has not got yet (busy,
        // or held for a restart), and whom each waits on
        let queued = self.queued();
        if !queued.is_empty() {
            // the one Alt+↑ takes back says so, as omp's queue does
            let editable = queued.iter().rev().map(|q| q.0).find(|&id| self.cancellable(id));
            let items = queued.into_iter().map(|(id, body, who)| -> Node<Msg> {
                let cancel = self.cancellable(id) && Some(id) != editable;
                let edit = (Some(id) == editable).then(|| {
                    ui::row().key("edit").prop("align", "center").prop("gap", "xs").child(ui::kbd(["alt", "up"]).key("keys")).child(
                        ui::button("Edit")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("btn")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Take it back to mend; no member has it yet")
                            .on_click(Msg::CancelQueued(id)),
                    )
                });
                ui::row()
                    .key(format!("q{id}"))
                    .role("omp.queue.item")
                    .prop("align", "center")
                    .prop("gap", "sm")
                    .child(ui::icon("corner-down-right").key("icon"))
                    .child(ui::text(body.lines().next().unwrap_or_default().to_owned()).key("text"))
                    .child(ui::text(format!("waits for {}", who.join(" "))).key("count").role("omp.queue.count"))
                    // quiet icons, their names as tooltips: buttons were too
                    // loud on the row
                    .child(
                        ui::button("")
                            .icon("send")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("steer")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Steer: stop their turns, so it reaches them now")
                            .on_click(Msg::SteerQueued(who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect())),
                    )
                    // only while no member has it
                    .children(cancel.then(|| {
                        ui::button("")
                            .icon("x")
                            .variant(ui::ButtonVariant::Quiet)
                            .key("cancel")
                            .size(ui::ButtonSize::Sm)
                            .prop("title", "Cancel: take it back to mend; no member has it yet")
                            .on_click(Msg::CancelQueued(id))
                    }))
                    .children(edit)
                    .into()
            });
            dock.push(ui::col().key("queue").role("omp.queue").children(items).into());
        }
        // nothing said yet: collab's welcome in place of its intro; any
        // other line, as /help's answer, ends it. It names the members, so
        // their tray waits.
        let fresh = self.first_screen();
        // what each member thinks the person writes next, newest first: a
        // click puts it in the empty composer, to edit before it goes
        if self.input.is_empty() && self.replying().is_none() && !why_shown && !self.ghosts.is_empty() {
            let items: Vec<_> = self.ghosts.iter().rev().map(|g| ui::Suggestion::new(g.clone()).icon("sparkles")).collect();
            dock.push(ui::suggestions().key("next").role("collab.next").items(items).on_activate(|g| Msg::Suggest(g.to_owned())).into());
        }
        if !fresh {
            dock.push(self.tray(&board));
        }
        // a reply being written shows in its box only, not here too
        // and a vote's why in its card's field
        let (text, cursor) = if self.replying().is_some() || why_shown { ("", 0) } else { (self.input.text(), self.input.cursor()) };
        let cursor: usize = text[..cursor].chars().map(char::len_utf16).sum();
        let mut ed = ui::editor()
            .key("ed")
            .text(text.to_owned())
            .cursor(cursor)
            // what a member thinks the person writes next, for Tab
            // (not while a reply or a vote's why is written elsewhere)
            .placeholder(match self.ghosts.last() {
                _ if self.searching.is_some() => "Search what you sent (Esc: your draft back)".to_owned(),
                Some(g) if self.replying().is_none() && !why_shown => format!("{g}  ⇥ Tab"),
                _ => "Message the group (@name for one member; / for commands)".to_owned(),
            })
            .sendable(true)
            .on_send(|t| Msg::Send(t.to_owned()))
            .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
            .on_focus(Msg::Focus);
        if self.input.all() && !text.is_empty() {
            ed = ed.anchor(0usize);
        }
        // the rest of a message sent before, for Tab or →
        if !why_shown && let Some(g) = self.history_ghost() {
            // only its line's rest, cut: a long paste sent before is not
            // drawn whole past the box (Tab still takes all of it)
            let mut shown: String = g.lines().next().unwrap_or_default().chars().take(60).collect();
            if shown.len() < g.len() {
                shown.push('…');
            }
            ed = ed.ghost(shown);
        }
        // a picked reference stands out in its kind's colour
        let decor = self.ref_decor(text);
        if !decor.is_empty() {
            ed = ed.decor(decor);
        }
        composer = composer.child(ed);
        composer = composer.child(self.composer_bar());
        dock.push(composer.into());
        let mut bar = ui::status().key("bar").prop("transparent", true);
        if self.wide {
            bar = bar.role("collab.beside");
        }
        // a narrowed stream says so, or what is not shown seems gone
        let only = match self.filter {
            Filter::All => None,
            Filter::Group => Some("group only".to_owned()),
            Filter::Agent(i) => Some(format!("@{} only", self.agents[i].name)),
        };
        if let Some(only) = only {
            bar = bar.child(
                ui::seg(format!("{only} · click for all")).key("filter").tone(Tone::Accent).prop("icon", "funnel-x").prop("priority", 2).on_click(Msg::ShowAll),
            );
        }
        // an open poll, so it is not forgotten; one the person has not voted
        // on waits in the warning tone, and a click makes its card the one
        // over the composer and shows the post that opened it
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(n) = id.parse::<i64>() else { continue };
            let seg = if self.hub.ballot(n, &self.opts.human, &mut options).unwrap_or(false) {
                ui::seg(format!("poll {id} · vote · {}", cut(question, 28))).tone(Tone::Warning).on_click(Msg::Ballot(n))
            } else {
                ui::seg(format!("poll {id} {voted} {}", cut(question, 28))).tone(Tone::Info)
            };
            bar = bar.child(seg.key(format!("poll{id}")).side(Side::Right).prop("icon", "list-checks"));
        }
        // a pause stands out until a click on it, or /resume, ends it
        if self.paused {
            let n = self.held.len();
            let label = if n == 0 { "Paused".to_owned() } else { format!("Paused · {n} waiting") };
            bar = bar.child(
                ui::seg(label)
                    .key("paused")
                    .side(Side::Right)
                    .tone(Tone::Warning)
                    .prop("icon", "pause")
                    .prop("title", "Resume: send the members what waits")
                    .on_click(Msg::Resume),
            );
        }
        // the restart stands out, green as a go: a new build waits on it,
        // and a click runs it; it takes the Keys seg's place
        if let Some((r, _)) = self.restart_label() {
            let mut seg = ui::seg(r.trim_start_matches("⟳ ").to_owned()).key("restart").side(Side::Right).tone(Tone::Success).prop("icon", "repeat");
            if !self.building && !self.waiting {
                seg = seg.on_click(Msg::Restart);
            }
            bar = bar.child(seg);
        } else if !fresh {
            // the keys and commands, a click away, so none has to be known first
            bar = bar.child(ui::seg("Help").key("keys").side(Side::Right).prop("icon", "keyboard").on_click(Msg::Keys));
        }
        dock.push(bar.into());
        if self.tape {
            layer.push(self.tape());
        }
        if fresh {
            // a release's notes stay, under it
            let news = (0..self.entries.len()).filter(|&i| super::is_update(&self.entries[i])).map(|i| self.node(i, false, false));
            main = std::iter::once(self.welcome()).chain(news).collect();
        }
        let view = View::new().main(ui::col().children(main)).dock(dock);
        if layer.is_empty() { view } else { view.layer(ui::col().children(layer)) }
    }

    /// The person's posts that wait for a member: queued for its turn's end
    /// or held for a restart; each once, oldest first, with whom it waits for.
    pub(super) fn queued(&self) -> Vec<(i64, String, Vec<String>)> {
        let from = format!("@{} wrote to ", self.opts.human);
        // one the member already read in the group (read, a refused post)
        // is not waiting any more: its turn's end drops it
        let waiting = self.agents.iter().filter(|a| !a.removed && !a.queue.is_empty()).flat_map(|a| {
            let seen = self.hub.seen(&a.name);
            a.queue.iter().filter(move |(id, _)| *id > seen).map(move |(_, t)| (a.name.as_str(), t.as_str()))
        });
        let held = self.held.iter().map(|(n, _, t)| (n.as_str(), t.as_str()));
        let mut out: Vec<(i64, String, Vec<String>)> = Vec::new();
        for (name, text) in waiting.chain(held) {
            let Some((id, rest)) = text.strip_prefix("[collab] #").and_then(|t| t.split_once(' ')) else { continue };
            let (Ok(id), Some(body)) = (id.parse::<i64>(), rest.strip_prefix(from.as_str()).and_then(|r| r.split_once(":\n")).map(|(_, b)| b)) else {
                continue;
            };
            let body = body.rsplit_once("\n\nCall `read`").map_or(body, |(b, _)| b);
            match out.iter_mut().find(|q| q.0 == id) {
                Some(q) => q.2.push(format!("@{name}")),
                None => out.push((id, body.to_owned(), vec![format!("@{name}")])),
            }
        }
        out.sort_by_key(|q| q.0);
        out
    }

    /// The members as tern's tray: a card each, in the group's order so
    /// none moves when another starts or ends a turn, then a card for each
    /// shell one runs in the background; quiet (its dots) while none works,
    /// asks or runs a shell.
    fn tray(&self, board: &str) -> Node<Msg> {
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let quiet = self.quiet();
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let jobs: Vec<(&Agent, &Job)> = members.iter().flat_map(|&a| a.jobs.iter().map(move |j| (a, j))).collect();
        let run = |a: &Agent, j: &Job| self.watched.get(&job_ref(a, j)).and_then(|r| r.as_deref());
        let peek = self.peek.as_deref().and_then(|n| match members.iter().find(|a| a.name == n) {
            Some(a) => Some(self.peek_at(a, board)),
            None => jobs.iter().find(|(a, j)| job_ref(a, j) == n).map(|&(a, j)| job_peek(a, j, run(a, j))),
        });
        let mut tray = ui::col()
            .key("tray")
            .role("omp.tray")
            .hidden(members.is_empty())
            .prop("quiet", quiet)
            .children(members.into_iter().map(|a| tray_card(a, board)))
            .children(jobs.into_iter().map(|(a, j)| job_card(a, j, run(a, j))))
            .children(self.subs().map(|(id, e)| sub_card(&self.agents[e.agent.unwrap_or_default()], id, e)));
        if let Some(peek) = peek {
            tray = tray.prop("peek", self.peek.clone()).child(peek);
        }
        tray.on_action_with("tray.peek", move |a| Msg::Peek(value(a)))
            .on_action_with("tray.open", move |a| Msg::Open(value(a)))
            .on_action_with("tray.stop", move |a| Msg::Stop(value(a)))
            .on_action_with("agent.steer", move |a| Msg::Steer(value(a)))
            .on_action_with("fleet.tape", move |a| Msg::Tape(value(a) == "on"))
            .into()
    }

    /// A tray card's Stop: a member's ends its turn; a background shell's
    /// or subagent's (name/id) asks its member's Claude Code to stop it by
    /// its task id, a shell's card going with the list that then comes, a
    /// subagent's with its report.
    fn stop(&mut self, r: String) {
        let Some((name, id)) = r.split_once('/') else { return self.interrupt(&[r]) };
        let Some(i) = crate::agents::find(&self.agents, name) else { return };
        let job = self.agents[i].jobs.iter().find(|j| j.id == id).map(|j| (j.id.clone(), j.what.clone()));
        let sub = || {
            let e = &self.entries[*self.tools.get(id)?];
            Some((e.bg.clone().filter(|t| !t.is_empty())?, tool_line(&e.text).target.to_owned()))
        };
        let Some((task, what)) = job.or_else(sub) else { return };
        match self.agents[i].stop_job(&task) {
            Ok(()) => self.info(format!("stopping @{name}'s {what}")),
            Err(err) => self.error(format!("could not stop @{name}'s {what}: {err}")),
        }
    }

    /// Whether the tray is folded to its dots: no member works, asks or
    /// runs a shell or a subagent in the background.
    fn quiet(&self) -> bool {
        !self.agents.iter().any(|a| !a.removed && (matches!(a.status, Status::Working | Status::Asking) || !a.jobs.is_empty())) && self.subs().next().is_none()
    }

    /// The subagents members sent to the background that still run, each
    /// with its Agent call's id, oldest first; none of a removed member.
    pub(super) fn subs(&self) -> impl Iterator<Item = (&String, &super::Entry)> {
        let mut subs: Vec<_> = self
            .tools
            .iter()
            .map(|(id, &ix)| (id, &self.entries[ix]))
            .filter(|(_, e)| e.bg.is_some() && e.agent.is_some_and(|i| !self.agents[i].removed))
            .collect();
        subs.sort_by_key(|(_, e)| e.since);
        subs.into_iter()
    }

    /// The closer look at a member's card, inside the tray: its name, what
    /// it holds, its turn's time and its buttons, then the task it holds
    /// and its last tool calls, the running one timed live.
    fn peek_at(&self, a: &Agent, board: &str) -> Node<Msg> {
        let (status, _) = tray_status(a);
        let me = format!("@{}", a.name);
        let mut meta = vec![activity(a)];
        meta.extend(super::context_span(a.context, a.window).map(|(share, _)| format!("context {share}")));
        meta.extend(cache_state(a).map(|c| c.0));
        let mut head = ui::row()
            .key("head")
            .role("omp.tray.peek.head")
            .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", status))
            .child(ui::text(me.clone()).key("name").role("omp.tray.name").prop("wrap", "none"))
            .child(
                ui::text(meta.join(" · ").replace('\n', " "))
                    .key("meta")
                    .role("omp.tray.peek.meta")
                    .prop("wrap", "none")
                    .prop("truncate", "end")
                    .prop("grow", 1)
                    .prop("shrink", 1),
            );
        if let Some(t) = a.since.filter(|_| status == "running") {
            head = head.child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", t.elapsed().as_millis() as u64));
        }
        head = head.child(ui::button("Open").key("open").keys(["enter"]).on_click(Msg::Open(a.name.clone())));
        if status == "running" {
            // a word into its turn: "!@name " in the composer cuts in
            head = head.child(ui::button("Steer").key("steer").on_click(Msg::Steer(a.name.clone())));
            head = head.child(ui::button("Stop turn").key("stop").on_click(Msg::Stop(a.name.clone())));
        }
        head = head.child(ui::button("×").key("close").on_click(Msg::Peek(String::new())));
        let mut peek = ui::col().key("peek").role("omp.tray.peek").prop("ref", a.name.clone()).child(head);
        let owned = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str()));
        if let Some((id, _, title)) = owned {
            peek = peek.child(
                ui::text(format!("task {id} · {}", part_of(title).1)).key("task").role("omp.tray.peek.task").prop("wrap", "none").prop("truncate", "end"),
            );
        }
        // its last calls, newest first: the one at work shows unscrolled
        let i = crate::agents::find(&self.agents, &a.name);
        let all: Vec<usize> = (0..self.entries.len()).rev().filter(|&n| self.entries[n].agent == i && matches!(self.entries[n].kind, Kind::Tool(_))).collect();
        // what it has cost so far, as an inspector would say it (poll 11):
        // its tokens of its window, its spend, its calls in the stream, its
        // branch against the main checkout
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(format!("{}K of {}K tokens", a.context / 1000, a.window / 1000));
        }
        if a.cost() > 0.0 {
            facts.push(format!("${:.2}", a.cost()));
        }
        if !all.is_empty() {
            facts.push(format!("{} tool call{}", all.len(), if all.len() == 1 { "" } else { "s" }));
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("collab/{} {}", a.name, super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            let facts = ui::span(facts.join(" · ")).style(ui::Token::Dim);
            peek = peek.child(ui::text(facts).key("facts").prop("wrap", "none").prop("truncate", "end"));
        }
        let calls: Vec<usize> = all.into_iter().take(PEEK_CALLS).collect();
        if !calls.is_empty() {
            let rows = calls.into_iter().map(|n| {
                let e = &self.entries[n];
                let Kind::Tool(state) = e.kind else { unreachable!() };
                let line = tool_line(&e.text);
                let time = ui::node("elapsed").key("time").role("omp.tray.time");
                let (state, time) = match (state, e.took) {
                    (ToolState::Running, _) => ("run", time.prop("age", e.since.elapsed().as_millis() as u64)),
                    (ToolState::Failed, took) => ("err", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                    (_, took) => ("ok", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                };
                ui::row()
                    .key(n)
                    .role("omp.tray.ev")
                    .prop("state", state)
                    .child(ui::text(line.name.to_owned()).key("tool").role("omp.tray.ev.tool").prop("wrap", "none"))
                    .child(
                        ui::text(line.target.replace('\n', " "))
                            .key("text")
                            .role("omp.tray.ev.text")
                            .prop("wrap", "none")
                            .prop("truncate", "end")
                            .prop("grow", 1),
                    )
                    .child(time)
            });
            peek = peek.child(ui::col().key("tail").role("omp.tray.tail").children(rows));
        }
        peek.into()
    }

    /// Alt+↑ in an empty composer: the newest of the person's posts no
    /// member has yet back in it, to mend and send again.
    pub(super) fn edit_queued(&mut self, k: &KeyEvent) -> bool {
        if (k.code, k.modifiers) != (KeyCode::Up, KeyModifiers::ALT) || !self.input.is_empty() || self.panel.is_some() {
            return false;
        }
        let Some(id) = self.queued().into_iter().rev().map(|q| q.0).find(|&id| self.cancellable(id)) else { return false };
        self.unsend(id);
        true
    }

    /// ↑ and ↓ in the composer: what the person sent before, newest
    /// first; ↓ past the newest brings the draft back. Not while a list or
    /// panel takes them, nor inside a draft of several lines, nor while an
    /// ask's or a poll's card stands in the composer's place: its ❯ takes them.
    pub(super) fn recall(&mut self, k: &KeyEvent) -> bool {
        let up = match (k.code, k.modifiers) {
            (KeyCode::Up, KeyModifiers::NONE) => true,
            (KeyCode::Down, KeyModifiers::NONE) => false,
            _ => return false,
        };
        // a recalled "/restart" opens the / list: the walk goes on past it,
        // not into the list
        let walking = self.recall.as_ref().is_some_and(|(at, _)| self.sent.get(*at).is_some_and(|s| s == self.input.text()));
        // an entry's open box takes the arrows to scroll
        if self.sent.is_empty()
            || self.panel.is_some()
            || self.detail.is_some()
            || self.searching.is_some()
            || (!walking && !self.list().is_empty())
            || (!self.tern && self.card())
        {
            return false;
        }
        // a recalled message edited is the new draft: the walk starts again from it
        if self.recall.as_ref().is_some_and(|(at, _)| self.sent[*at] != self.input.text()) {
            self.recall = None;
        }
        let text = match self.recall.take() {
            None if !up || self.input.text().contains('\n') => return false,
            None => {
                let at = self.sent.len() - 1;
                self.recall = Some((at, self.input.text().to_owned()));
                self.sent[at].clone()
            }
            Some((at, draft)) if up => {
                let at = at.saturating_sub(1);
                let text = self.sent[at].clone();
                self.recall = Some((at, draft));
                text
            }
            Some((at, draft)) if at + 1 == self.sent.len() => draft,
            Some((at, draft)) => {
                self.recall = Some((at + 1, draft));
                self.sent[at + 1].clone()
            }
        };
        self.input.set(text);
        true
    }

    /// The first screen, collab's own: its logo, the
    /// bloom, the name and version, the members, a tip.
    fn welcome(&self) -> Node<Msg> {
        let mut welcome = ui::col().key("welcome").role("collab.welcome");
        if let Some(blob) = &self.logo {
            welcome = welcome.child(ui::image().blob(blob.clone()).w(72.0).h(68.0).alt("collab").key("logo").role("collab.logo"));
        }
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        welcome
            .child(ui::text("collab").key("word").role("collab.word"))
            .child(ui::text(format!("v{}", env!("CARGO_PKG_VERSION"))).key("version").role("collab.version"))
            .child(ui::text(names.join("  ")).key("members").role("collab.members"))
            .child(ui::text("a message wakes everyone, @name only that member · /help").key("tip").role("collab.tip"))
            .into()
    }

    /// The composer's bar, as omp's: where the group works at the left
    /// (tern puts the folder in it, collab the branch); at the right Stop
    /// while a member works, else the send key.
    fn composer_bar(&self) -> Node<Msg> {
        let mut place = ui::status().key("extras").role("omp.composer.extras").prop("transparent", true).prop("grow", 1);
        // the person's inbox, first under the prompt, as the ratatui rule
        // has it (semih #6100): what is unread in the warning tone (it shows
        // on the icon); a click opens the posts to the person. An envelope:
        // tern's icon set has none, so its Nerd Font glyph, which tern draws
        // as an icon in the text; with no icon slot the tone shows on the
        // text, through collab's sheet. Its key in its hover tip and in
        // /help, not on the bar (semih #5014).
        let n = self.unread.len();
        let inbox = if n == 0 { ui::seg(format!("{ENVELOPE}messages")) } else { ui::seg(format!("{ENVELOPE}messages · {n} new")).tone(Tone::Warning) };
        // on the welcome there is nothing in it, and the keys are in its tip's /help
        if !self.first_screen() || n > 0 {
            place = place.child(inbox.key("unread").prop("title", "My Messages  Ctrl+P").on_click(Msg::Inbox));
        }
        if !self.head.is_empty() {
            place = place.child(
                ui::seg(self.head.clone())
                    .key("head")
                    .prop("icon", "git-branch")
                    .prop("title", "Recent commits and the members' branches")
                    .on_click(Msg::Branch),
            );
        }
        // who the message goes to, as the ratatui rule says it: a name that
        // is no member's stands out before it is sent; not for
        // a reply, which goes to its post's writer, nor a vote's
        // why, which is a /vote and so goes to no one
        if !self.input.is_empty()
            && self.replying().is_none()
            && let Some(to) = self.recipients()
        {
            // the bar draws a seg's text, not its tone: the color is the span's
            let text = if to.starts_with("→ no one") {
                ui::span(to).style(ui::Token::Warning).into()
            } else if to.starts_with("interrupts") {
                ui::span(to).style(ui::Token::Accent).into()
            } else {
                ui::Text::from(to)
            };
            place = place.child(ui::seg(text).key("to"));
        }
        // each reference picked, by its icon, in its colour: it was taken
        // and, hovered, what it is: its title and where it stands
        let gh = self.gh_refs.borrow();
        let picked = super::refs::tokens(self.input.text());
        let mut board = String::new();
        if !picked.is_empty() {
            let _ = self.hub.board(&mut board);
        }
        let tasks = super::refs::board_tasks(&board);
        let now = chrono::Utc::now().timestamp();
        for (i, (_, _, scheme, n)) in picked.into_iter().enumerate() {
            let (icon, name) = super::refs::chip(scheme, n);
            let text = ui::span(name).style(super::refs::style(scheme, n, &gh.refs));
            let mut seg = ui::seg(text).key(format!("ref.{i}")).prop("icon", icon);
            let task = || self.hub.read(|s| s.task(n as i64)).ok().flatten().map(|(status, owner, title, _)| (status, owner, title));
            let message = || {
                let e = self.entries.iter().find(|e| e.post == n as i64)?;
                let body = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b);
                Some((e.who.clone(), body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned()))
            };
            if let Some((title, line)) = super::refs::card(scheme, n, &tasks, task, &gh.refs, message, now) {
                let card: ui::Col<Msg> =
                    ui::col().child(ui::text(ui::span(title).style(ui::Token::Strong))).child(ui::text(ui::span(line).style(ui::Token::Muted)));
                seg = seg.hovercard(card);
            }
            place = place.child(seg);
        }
        drop(gh);
        // a context near its compaction, while the tray is folded and its
        // cards' meters do not show: as the ratatui status line,
        // from 70%, in the error tone from 90%
        if self.quiet() {
            for a in self.agents.iter().filter(|a| !a.removed && a.window > 0) {
                let share = a.context * 100 / a.window;
                if share >= 70 {
                    let tone = if share >= 90 { ui::Token::Error } else { ui::Token::Warning };
                    let text = ui::span(format!("@{} context {share}%", a.name)).style(tone);
                    place = place.child(ui::seg(text).key(format!("context.{}", a.name)));
                }
            }
        }
        // the group's spend at a glance, as the ratatui status line has it;
        // each member's own is on its tray card
        // before it, the members' window, where each one's model and effort
        // switch (semih #4779)
        let members = self.agents.iter().filter(|a| !a.removed).count();
        if members > 0 {
            place = place.child(
                ui::seg(if members == 1 { "1 member".to_owned() } else { format!("{members} members") })
                    .key("crew")
                    .prop("icon", "users")
                    .prop("title", "Each member's model and effort  Ctrl+O")
                    .on_click(Msg::Members),
            );
        }
        let spend: f64 = self.agents.iter().filter(|a| !a.removed).map(|a| a.cost()).sum();
        if spend > 0.0 {
            place = place.child(ui::seg(format!("${spend:.2}")).key("spend").tone(Tone::Muted).prop("title", "What the group has spent").on_click(Msg::Spend));
        }
        let working = self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
        let end: Node<Msg> = if working {
            ui::text("").key("stop").role("omp.composer.stop").prop("title", "Stop every member at work").on_click(Msg::StopAll).into()
        } else {
            ui::node("kbd").key("send").role("omp.composer.send").prop("keys", serde_json::json!(["enter"])).prop("title", "Send  ⏎").on_click(Msg::Submit)
        };
        ui::row().key("bar").role("omp.composer.bar").prop("align", "center").prop("gap", "sm").child(place).child(end).into()
    }

    /// tern's Work Tape over the whole view, its lanes `tape_lanes`'.
    fn tape(&self) -> Node<Msg> {
        let (start, now, lanes) = self.tape_lanes();
        let lanes = lanes.into_iter().map(|l| -> Node<Msg> {
            let spans = l.spans.into_iter().map(|s| -> Node<Msg> {
                let mut span = ui::row().key(s.key).role("omp.tape.span").prop("t0", s.t0).prop("state", s.state).prop("label", s.label);
                // the tool colors its category; a file it read or edited is a door
                if let Some(tool) = s.tool {
                    span = span.prop("tool", tool);
                }
                if let Some(file) = s.file {
                    span = span.prop("target", serde_json::json!({ "kind": "file", "value": file }));
                }
                if let Some(t1) = s.t1 {
                    span = span.prop("t1", t1);
                }
                span.into()
            });
            let mut lane = ui::col()
                .key(l.key.clone())
                .role("omp.tape.lane")
                .prop("ref", l.key)
                .prop("name", l.name)
                .prop("kind", if l.member { "agent" } else { "job" })
                .prop("status", l.status);
            if !l.meta.is_empty() {
                lane = lane.prop("meta", l.meta);
            }
            lane.children(spans).into()
        });
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let tape = ui::col()
            .key("tape")
            .role("omp.tape")
            .prop("start", start)
            .prop("now", now)
            .prop("follow", true)
            .children(lanes)
            .on_action_with("fleet.tape", move |a| Msg::Tape(value(a) == "on"))
            .on_action_with("tray.thread", move |a| Msg::Thread(value(a)));
        ui::overlay().key("tape").role("omp.overlay.tape").size(ui::OverlaySize::Full).prop("modal", true).child(tape).into()
    }

    /// The Work Tape's lanes, from its start to now (ms since the epoch):
    /// a lane per member, a span per tool call it made, from when it began
    /// to when it ended (open while it runs), with its line as the label;
    /// under them a lane per task the group moved, its stages from
    /// collab's notices.
    pub(super) fn tape_lanes(&self) -> (u64, u64, Vec<TapeLane>) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let ms = |since: Instant| now.saturating_sub(since.elapsed().as_millis() as u64);
        let mut start = now;
        // each member's calls, and the permissions it waited on, in one pass
        // over the stream, its latest only
        let mut calls: Vec<Vec<usize>> = vec![Vec::new(); self.agents.len()];
        for (n, e) in self.entries.iter().enumerate().rev() {
            if let (Kind::Tool(_) | Kind::Ask(_), Some(i)) = (e.kind, e.agent)
                && calls.get(i).is_some_and(|c| c.len() < TAPE_SPANS)
            {
                calls[i].push(n);
            }
        }
        let mut lanes: Vec<TapeLane> = Vec::new();
        for (i, a) in self.agents.iter().enumerate().filter(|(_, a)| !a.removed) {
            let mut spans: Vec<TapeSpan> = Vec::new();
            for &n in calls[i].iter().rev() {
                let e = &self.entries[n];
                let t0 = ms(e.since);
                start = start.min(t0);
                // a permission it waited on: open while it waits, red once denied
                let state = match e.kind {
                    Kind::Tool(ToolState::Running) | Kind::Ask(AskState::Pending) => "run",
                    Kind::Tool(ToolState::Failed) | Kind::Ask(AskState::Denied | AskState::Withdrawn) => "err",
                    _ => "ok",
                };
                let line = tool_line(&e.text);
                let ask = matches!(e.kind, Kind::Ask(_));
                let (label, tool) = if ask { (format!("asks: {}", cut(&e.text, 74)), "ask".to_owned()) } else { (cut(&e.text, 80), line.name.to_lowercase()) };
                let file = (!ask && matches!(line.name, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") && !line.target.is_empty())
                    .then(|| line.target.to_owned());
                spans.push(TapeSpan { key: n, t0, t1: e.took.map(|took| t0 + took.as_millis() as u64), state, label, tool: Some(tool), file });
            }
            // its spend beside its name, as omp's lanes have it
            let meta = if a.cost() > 0.0 { format!("${:.2}", a.cost()) } else { String::new() };
            lanes.push(TapeLane { key: a.name.clone(), name: format!("@{}", a.name), member: true, status: tray_status(a).0, meta, spans });
        }
        // a lane per task the group moved since the stream began: where its
        // time went, at work, in its check, in review, waiting for its merge
        let began = self.entries.first().map_or(now, |e| ms(e.since)) as i64;
        let mut flow = Vec::new();
        let _ = self.hub.flow(TAPE_FLOW, &mut flow);
        let mut tasks = task_lanes(&flow);
        tasks.retain(|l| l.stages.iter().any(|s| s.2.is_none_or(|t1| t1 >= began)));
        tasks.sort_by_key(|l| l.id);
        for l in &tasks[tasks.len().saturating_sub(TAPE_TASKS)..] {
            let mut spans: Vec<TapeSpan> = Vec::new();
            // what began before the stream is drawn from its start, so an old
            // claim does not squeeze every lane; what ended before is not
            for (n, (label, t0, t1, failed)) in l.stages.iter().enumerate().filter(|(_, (_, _, t1, _))| t1.is_none_or(|t1| t1 >= began)) {
                let t0 = (*t0).max(began);
                start = start.min(t0 as u64);
                let state = match (t1, failed) {
                    (None, _) => "run",
                    (_, true) => "err",
                    _ => "ok",
                };
                spans.push(TapeSpan { key: n, t0: t0 as u64, t1: t1.map(|t| t as u64), state, label: label.clone(), tool: None, file: None });
            }
            let status = match l.stages.last() {
                Some((_, _, None, _)) => "running",
                _ if l.merged => "done",
                _ if l.dropped => "stopped",
                _ => "queued",
            };
            // a lane whose claim is older than the notices read has no owner yet
            let owner = if l.owner.is_empty() { String::new() } else { format!("@{} · ", l.owner) };
            let meta = format!("{owner}{}", self.titles.get(&l.id).map_or(String::new(), |t| cut(t, 48)));
            let key = format!("task {}", l.id);
            lanes.push(TapeLane { key: key.clone(), name: key, member: false, status, meta: meta.trim_end_matches(" · ").to_owned(), spans });
        }
        (start, now, lanes)
    }

    /// Each merge's group cost and each task's cost, in task order.
    pub(super) fn costs(&self) -> (Vec<f64>, Vec<f64>) {
        let mut measured = Vec::new();
        let _ = self.hub.metrics(&mut measured);
        // a metric's last value per task, in task order
        // none of $0: no turn costs nothing, so it is a cost never counted,
        // as before 359 every one was
        let of = |name: &str| measured.iter().filter(|m| m.name == name && m.last > 0.0).map(|m| m.last).collect::<Vec<f64>>();
        (of("group cost"), of("cost"))
    }

    /// The Spend sheet, as omp's /usage has it: the group's spend, the mean
    /// cost of a merge and of a task as tiles; each merge's group cost in
    /// task order as a line, a saving's before and after; a row per member.
    fn spend(&self) -> Vec<Node<Msg>> {
        let (merges, tasks) = self.costs();
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).collect();
        let stat = |key: &str, label: &str, value: String, sub: String| -> Node<Msg> {
            ui::col()
                .key(key.to_owned())
                .role("omp.usage.stat")
                .child(ui::text(label.to_owned()).key("label").role("omp.usage.stat.label"))
                .child(ui::text(value).key("value").role("omp.usage.stat.value"))
                .child(ui::text(sub).key("sub").role("omp.usage.stat.sub"))
                .into()
        };
        // short words: the sheet's tiles are narrow
        let mut stats = vec![stat("total", "Spent", format!("${:.2}", members.iter().map(|a| a.cost()).sum::<f64>()), "in all".to_owned())];
        if !merges.is_empty() {
            stats.push(stat("merge", "Merge", format!("${:.2}", mean(&merges)), format!("mean of {}", merges.len())));
        }
        if !tasks.is_empty() {
            stats.push(stat("task", "Task", format!("${:.2}", mean(&tasks)), format!("mean of {}", tasks.len())));
        }
        let mut rows: Vec<Node<Msg>> = vec![ui::row().key("stats").role("omp.usage.stats").children(stats).into()];
        // the account's usage limits, as the last call left them: a bar
        // each, warning past 75% and bad past 90%
        if !self.limits.is_empty() {
            let bars = self.limits.iter().map(|l| {
                ui::meter()
                    .key(l.name.clone())
                    .value(l.used)
                    .thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) })
                    .style(ui::MeterStyle::Bar)
                    .label(format!("{} limit · {:.0}%", super::limit_name(&l.name), l.used * 100.0))
                    .total(format!("resets {}", super::resets_at(l.resets)))
                    .into()
            });
            rows.push(ui::col().key("limits").gap("sm").children(bars.collect::<Vec<Node<Msg>>>()).into());
        }
        if merges.len() > 1 {
            let points: Vec<_> = merges.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
            let summary = format!("each merge's group cost, ${:.2} → ${:.2}", merges[0], merges[merges.len() - 1]);
            rows.push(ui::chart(ui::ChartKind::Line).series(points).summary(summary).unit("$").last(true).key("merges").into());
        }
        // what the group spent each day, from the turns kept, so it outlives
        // a restart
        let days = &self.days;
        if days.iter().any(|&(_, d)| d > 0.0) {
            let bars: Vec<_> = days
                .iter()
                .map(|&(day, value)| ui::Point { value, title: Some(format!("{}: ${value:.2}", day.format("%b %-d"))), ..ui::Point::default() })
                .collect();
            // read at a turn's end: past midnight with none since, its last
            // day is yesterday
            let (last, spent) = days[days.len() - 1];
            let when = if last == chrono::Local::now().date_naive() { "today".to_owned() } else { last.format("%b %-d").to_string() };
            let summary = format!("spent each day, the last {}; {when} ${spent:.2}", days.len());
            rows.push(ui::chart(ui::ChartKind::Bars).series(bars).summary(summary).key("days").into());
        }
        // each member's context at its turns' ends, in K: a compaction is a
        // drop, and the dashed line is where a merge or a turn with no task
        // compacts it
        if members.iter().any(|a| !a.contexts.is_empty()) {
            let lines: Vec<_> = members
                .iter()
                .filter(|a| !a.contexts.is_empty())
                .map(|a| ui::Series::new(a.contexts.iter().map(|&c| Some((c / 1000) as f64)).collect::<Vec<_>>()).label(format!("@{}", a.name)))
                .collect();
            let at = ui::ChartMark {
                value: (super::COMPACT_AT / 1000) as f64,
                title: Some("compacted past this after a merge or a turn with no task".into()),
                ..ui::ChartMark::default()
            };
            rows.push(
                ui::chart(ui::ChartKind::Line)
                    .multi_series(lines)
                    .marks(vec![at])
                    .unit("K")
                    .summary(format!("context at each turn's end; a merge or a turn with no task compacts past {}K", super::COMPACT_AT / 1000))
                    .key("contexts")
                    .into(),
            );
        }
        if let Some(map) = self.activity_map() {
            rows.push(map);
        }
        let items = members
            .iter()
            .map(|a| {
                let context = if a.window > 0 { format!("{}K of {}K tokens", a.context / 1000, a.window / 1000) } else { String::new() };
                ui::item(format!("@{}", a.name)).key(a.name.clone()).detail(context).value(format!("${:.2}", a.cost())).into()
            })
            .collect::<Vec<Node<Msg>>>();
        rows.push(ui::list().key("members").children(items).into());
        rows
    }

    /// Who worked when: a row per member, a column per 10 minutes of the
    /// stream (its last 24, by its entries' times, so a quiet stretch with
    /// nothing in the stream has none), each cell shaded by the member's
    /// tool calls then. None before any member made one.
    fn activity_map(&self) -> Option<Node<Msg>> {
        let (slots, most) = self.activity_slots()?;
        let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed).collect();
        let cells: Vec<Vec<_>> = members.iter().map(|&i| slots.iter().map(|(_, c)| (c[i] > 0).then(|| c[i] as f64 / most as f64)).collect()).collect();
        let tips: Vec<Vec<_>> = members
            .iter()
            .map(|&i| {
                slots
                    .iter()
                    .map(|(s, c)| (c[i] > 0).then(|| format!("@{} {s}: {} call{}", self.agents[i].name, c[i], if c[i] == 1 { "" } else { "s" })))
                    .collect()
            })
            .collect();
        // a label each half hour, so they stay apart
        let cols: Vec<_> = slots.iter().enumerate().step_by(3).map(|(at, (s, _))| ui::ChartCol { at: at as u32, label: s.clone() }).collect();
        Some(
            ui::chart(ui::ChartKind::Heatmap)
                .rows(members.iter().map(|&i| format!("@{}", self.agents[i].name)).collect::<Vec<_>>())
                .cols(cols)
                .cells(cells)
                .tips(tips)
                .summary("tool calls per 10 minutes: who worked when")
                .key("activity")
                .role("collab.activity")
                .into(),
        )
    }

    /// The toast: the newest message for the person, who wrote and its
    /// first line; else the latest notice that moved the work (merged,
    /// approved, sent back), who did what and the task's title. Its entry,
    /// head, line under it and tone ("info", "success" or "error").
    pub(super) fn toast(&self) -> Option<(usize, String, String, &'static str)> {
        let news = (0..self.entries.len())
            .rev()
            .filter(|&i| self.visible(&self.entries[i]))
            .take(SHOWN)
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

    /// The stream's last 24 slots of 10 minutes ("20:10"), by its entries'
    /// times, each with every member's tool calls in it, and the most calls
    /// in one; none before any member made one.
    pub(super) fn activity_slots(&self) -> Option<(Slots, u32)> {
        const SLOTS: usize = 24;
        let mut slots: Slots = Vec::new();
        for e in &self.entries {
            let Some(hm) = e.at.get(..4) else { continue };
            let slot = format!("{hm}0");
            if slots.last().is_none_or(|(s, _)| *s != slot) {
                slots.push((slot, vec![0; self.agents.len()]));
            }
            if let (Kind::Tool(_), Some(i), Some((_, calls))) = (e.kind, e.agent, slots.last_mut()) {
                calls[i] += 1;
            }
        }
        let slots = slots.split_off(slots.len().saturating_sub(SLOTS));
        let most = slots.iter().flat_map(|(_, c)| c.iter().copied()).max().filter(|&m| m > 0)?;
        Some((slots, most))
    }

    /// My messages' rows, newest first: a row a conversation, its newest
    /// post to the person, who wrote it with its kind and how many posts it
    /// holds, its first line, and whether any of them is unread.
    pub(super) fn inbox(&self) -> Vec<(usize, String, String, bool)> {
        let me = format!("@{}", self.opts.human);
        let roots = self.threads();
        let root = |j: usize| roots[j].unwrap_or(j);
        let mut seen = std::collections::HashSet::new();
        (0..self.entries.len())
            .rev()
            .filter(|&i| (self.entries[i].kind == (Kind::Post { to_me: true }) || self.review_for_me(&self.entries[i])) && seen.insert(root(i)))
            .take(MEMBER_SHOWN)
            .map(|i| {
                let e = &self.entries[i];
                let thread: Vec<usize> = (0..roots.len()).filter(|&j| root(j) == root(i)).collect();
                let (kind, body) = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).unwrap_or(("", &e.text));
                let first = text::unheaded(body).lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
                // all of them are to the person: its name leading one says nothing
                let first = first.strip_prefix(&me).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
                let mut who = if kind.is_empty() { format!("@{}", e.who) } else { format!("@{} · {kind}", e.who) };
                if thread.len() > 1 {
                    who.push_str(&format!(" · {} messages", thread.len()));
                }
                // plain text: no markdown marks in a one-line glimpse
                (i, who, first.replace(['*', '`'], ""), thread.iter().any(|j| self.unread.contains(j)))
            })
            .collect()
    }

    /// The conversation of entry `i` as My messages shows it, oldest first:
    /// each post, its time and kind, and its body as written, without whom
    /// it reached or a reply's head.
    pub(super) fn conversation(&self, i: usize) -> Vec<(usize, String, String)> {
        self.thread(i)
            .into_iter()
            .map(|j| {
                let e = &self.entries[j];
                let kind = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or("", |(k, _)| k);
                let time = if kind.is_empty() { e.at.clone() } else { format!("{} · {kind}", e.at) };
                // the post as written, without its "[kind] "; the
                // person's own is kept unmasked, to take back
                let body = if e.kind == Kind::Mine { super::secrets::mask(&e.detail) } else { e.detail.clone() };
                // a reply's head, `@bob re #12 ("…"): `, the person's or
                // a member's, says what the conversation shows already
                (j, time, text::unheaded(&body).to_owned())
            })
            .collect()
    }

    /// A row's click in My messages: its post whole in the sheet, and it
    /// counts as read; none goes back to the list.
    pub(super) fn read(&mut self, i: Option<usize>) {
        if let Some(i) = i {
            // the whole conversation shows, so all of it is read
            let thread = self.thread(i);
            self.unread.retain(|u| !thread.contains(u));
        }
        // a draft in the composer waits aside while a post is answered
        match (self.reading, i) {
            (None, Some(_)) => self.draft = Some(self.input.take()),
            (Some(_), None) => self.left_post(),
            _ => {}
        }
        self.reading = i;
    }

    /// The post read whole is left: the draft it set aside is back, an
    /// unsent reply gone with it.
    pub(super) fn left_post(&mut self) {
        if let Some(d) = self.draft.take() {
            self.input.set(d);
        }
    }

    /// Whether `body` answers a post of the person's (its re://N): a
    /// member's answer to them is to them, an @name or not (semih #5831).
    pub(super) fn answers_mine(&self, body: &str) -> bool {
        answers(body).is_some_and(|n| self.entries.iter().any(|e| e.post == n && e.kind == Kind::Mine))
    }

    /// Each entry's conversation, as the first post of its thread: what
    /// each post answers followed back to one that answers none; none for
    /// what is not a post.
    fn threads(&self) -> Vec<Option<usize>> {
        let said = |e: &super::Entry| e.post > 0 && matches!(e.kind, Kind::Mine | Kind::Post { .. });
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
    pub(super) fn thread(&self, i: usize) -> Vec<usize> {
        let roots = self.threads();
        match roots.get(i).copied().flatten() {
            Some(r) => (0..roots.len()).filter(|&j| roots[j] == Some(r)).collect(),
            None => vec![i],
        }
    }

    /// A key tern sent, past the history's ↑↓: the entry to show, when
    /// Ctrl+G picked the oldest message for the person.
    fn tern_key(&mut self, k: KeyEvent) -> Option<usize> {
        // typing or deleting replaces the selection; any other key drops it
        let typed = matches!(k.code, KeyCode::Char(_)) && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let deleted = matches!(k.code, KeyCode::Backspace | KeyCode::Delete);
        let cut = self.input.take_all() && (typed || deleted);
        if cut {
            self.input.clear();
        }
        if !(cut && deleted) {
            self.key(k);
        }
        let reveal = (k.code == KeyCode::Char('g') && k.modifiers.contains(KeyModifiers::CONTROL)).then_some(self.sel).flatten();
        // tern draws no picked entry nor its detail, so none is kept: an
        // empty Enter would open one unseen, and the next Send only close
        // it, unsent
        self.sel = None;
        self.detail = None;
        reveal
    }

    /// A post's click in the inbox: the inbox closes, the stream shows the
    /// post (everything, if a filter hid it) and it counts as read.
    pub(super) fn goto(&mut self, i: usize) {
        self.panel = None;
        if !self.visible(&self.entries[i]) {
            self.filter = Filter::All;
        }
        self.unread.retain(|&u| u != i);
    }

    /// A tray card's click: that member's sheet, or none when it already
    /// shows.
    fn open(&mut self, name: &str) {
        // a background card's ref is its member's name, '/', its id: a
        // subagent's that took steps opens its steps
        let (name, id) = name.split_once('/').unwrap_or((name, ""));
        if !id.is_empty() && self.entries.iter().any(|e| e.under == id) {
            let open = self.panel.map(|(p, _)| p) == Some(Panel::Steps) && self.steps == id;
            self.steps = id.to_owned();
            self.panel = (!open).then_some((Panel::Steps, 0));
            return;
        }
        if let Some(i) = crate::agents::find(&self.agents, name) {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Member(i))).then_some((Panel::Member(i), 0));
        }
    }

    /// A member as tern's `agent` row: its state, the task it holds, the
    /// tool it runs, its context, spend and turn time; its other tasks
    /// under it.
    fn agent_row(&self, a: &Agent, board: &str) -> Node<Msg> {
        let status = match a.status {
            Status::Working => "running",
            Status::Asking | Status::NotStarted => "pending",
            Status::Idle => "idle",
            Status::Exited => "aborted",
        };
        let me = format!("@{}", a.name);
        let tasks = held(board, &me);
        // the task it holds; else its state, when no badge or tool line says it
        let task = match (tasks.first(), a.status) {
            (Some(t), _) => t.clone(),
            (None, Status::Working | Status::Asking) => String::new(),
            (None, _) => activity(a),
        };
        let mut badges = Vec::new();
        if a.status == Status::Asking {
            badges.push(serde_json::json!({ "text": "asks you", "tone": "warning" }));
        }
        if a.looping() {
            badges.push(serde_json::json!({ "text": "loop", "tone": "warning" }));
        }
        let mut stats = serde_json::Map::new();
        if a.window > 0 {
            stats.insert("context".into(), (a.context as f64 / a.window as f64).into());
        } else if a.context > 0 {
            stats.insert("tokens".into(), a.context.into());
        }
        if a.cost() > 0.0 {
            stats.insert("cost".into(), a.cost().into());
        }
        if let Some(t) = a.since {
            stats.insert("age".into(), (t.elapsed().as_millis() as u64).into());
        }
        let mut row =
            ui::node("agent").key(a.name.clone()).prop("name", me).prop("status", status).prop("task", task).prop("badges", badges).prop("stats", stats);
        // what it runs now: "Bash cargo test" is the tool and its intent
        if a.status == Status::Working
            && let Some(doing) = &a.doing
        {
            let (tool, intent) = doing.split_once(' ').unwrap_or((doing, ""));
            row = row.prop("tool", serde_json::json!({ "name": tool.to_lowercase(), "intent": intent }));
        }
        // under it, as the ratatui panel's facts: its tokens of its window
        // and its branch, even with the main checkout too; a line, not the
        // row's badge and meter label, which tern cuts or does not draw
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(format!("{}K of {}K tokens", a.context / 1000, a.window / 1000));
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("collab/{} {}", a.name, super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            row = row.child(ui::text(ui::span(facts.join(" · ")).style(ui::Token::Dim)).key("facts"));
        }
        for (n, t) in tasks.iter().enumerate().skip(1) {
            row = row.child(ui::text(ui::span(t.clone()).style(ui::Token::Dim)).key(format!("t{n}")));
        }
        row
    }

    /// A member's run of tool calls, the latest at `i`: one line that
    /// folds open into a line per call.
    fn run_trace(&self, i: usize) -> Node<Msg> {
        let e = &self.entries[i];
        // the run's calls are the member's latest tool calls before this one
        let mut calls: Vec<usize> =
            (0..i).rev().filter(|&j| self.entries[j].agent == e.agent && matches!(self.entries[j].kind, Kind::Tool(_))).take(e.run).collect();
        calls.reverse();
        calls.push(i);
        let lines: Vec<serde_json::Value> = calls
            .iter()
            .map(|&j| {
                let c = &self.entries[j];
                let l = tool_line(&c.text);
                let Kind::Tool(state) = c.kind else { unreachable!() };
                let mut line = serde_json::json!({ "id": j.to_string(), "title": l.name, "target": l.target, "status": tool_status(state) });
                if state == ToolState::Running {
                    line["age"] = (c.since.elapsed().as_millis() as u64).into();
                } else if let Some(t) = c.took {
                    line["took"] = (t.as_millis() as u64).into();
                }
                // a test or CI run's counts say more than its exit code
                if let Some(run) = &c.tests {
                    line["detail"] = run.summary().into();
                } else if !c.diffs.is_empty() {
                    line["detail"] = super::gitdiff::summary(&c.diffs).into();
                } else if let Some(jobs) = &c.ci {
                    line["detail"] = crate::tui::ci::summary(jobs).into();
                } else if let Some(d) = &c.diags {
                    line["detail"] = crate::tui::diags::summary(d).into();
                } else if let Some(m) = &c.matches {
                    line["detail"] = m.summary().into();
                } else if !l.why.is_empty() {
                    line["detail"] = l.why.into();
                }
                line
            })
            .collect();
        let Kind::Tool(state) = e.kind else { unreachable!() };
        let last = tool_line(&e.text);
        let mut t = ui::trace()
            .key(i)
            .prop("variant", "summary")
            .prop("status", tool_status(state))
            .prop("summary", format!("@{} · {} tool calls · {} {}", e.who, calls.len(), last.name, cut(last.target, 60)).trim_end())
            .prop("lines", lines)
            .on_toggle(move |c| Msg::Unfold(i, !c));
        // a line opens to its call's output; an old run's, once it is opened,
        // under any of its calls' keys: a run that grew has a later one
        let opened = calls.iter().any(|j| self.opened.contains(j));
        for &j in calls.iter().filter(|&&j| opened || self.carries(j)) {
            let out = output(&self.entries[j].detail);
            let out = (!out.is_empty()).then(|| output_node(&self.entries[j], out, "out".into()));
            // a command of several lines above its output, whole
            t = match (command_node(&self.entries[j]), out) {
                (Some(cmd), out) => t.child(ui::col().key(j.to_string()).child(cmd).children(out)),
                (None, Some(out)) => t.child(out.key(j.to_string())),
                (None, None) => t,
            };
        }
        if state == ToolState::Running {
            t = t.prop("age", e.since.elapsed().as_millis() as u64);
        }
        t.into()
    }

    /// A tool call's card carries its output: it is among the last
    /// WITH_OUTPUT entries, or the person opened it.
    fn carries(&self, i: usize) -> bool {
        i + WITH_OUTPUT >= self.entries.len() || self.opened.contains(&i)
    }

    /// The references in the composer's `text` as tern's styled ranges
    /// (UTF-16): a pull request or issue by its state, a task, a message.
    fn ref_decor(&self, text: &str) -> Vec<ui::Decor> {
        let gh = self.gh_refs.borrow();
        let u16_at = |b: usize| text[..b].encode_utf16().count();
        super::refs::tokens(text)
            .into_iter()
            .map(|(s, e, scheme, n)| ui::Decor { from: u16_at(s), to: u16_at(e), s: super::refs::style(scheme, n, &gh.refs).into(), fx: None })
            .collect()
    }

    /// The board's tasks as a checklist: a task with parts is a phase (its
    /// ring counts the parts already done), the tasks without parts one
    /// untitled phase.
    fn checklist(&self, board: &str, mode: &str) -> Option<Node<Msg>> {
        let mut cache = self.phases.borrow_mut();
        if cache.0 != board {
            *cache = (board.to_owned(), self.board_phases(board));
        }
        cache.1.as_ref().map(|p| ui::node("checklist").key(format!("tasks.{mode}")).prop("mode", mode).prop("phases", p.clone()))
    }

    pub(super) fn board_phases(&self, board: &str) -> Option<serde_json::Value> {
        let mut tops: Vec<Top> = Vec::new();
        for (id, state, title) in board.lines().filter_map(board_item) {
            let (of, title) = part_of(title);
            match of {
                None => tops.push((id, Some((state, title)), Vec::new())),
                Some(p) => {
                    if tops.last().is_none_or(|t| t.0 != p) {
                        tops.push((p, None, Vec::new()));
                    }
                    tops.last_mut().unwrap().2.push(check_item(id, state, title));
                }
            }
        }
        if tops.is_empty() {
            return None;
        }
        let mut phases = Vec::new();
        let mut lone = Vec::new();
        let mut settled = Vec::new();
        for (id, head, mut parts) in tops {
            settled.clear();
            if let Ok(n) = id.parse::<i64>() {
                let _ = self.hub.settled_parts(n, &mut settled);
            }
            for (n, status, title) in &settled {
                let status = if status == "done" { "done" } else { "dropped" };
                parts.push(serde_json::json!({ "id": n.to_string(), "text": format!("{n} · {title}"), "status": status }));
            }
            if parts.is_empty() {
                if let Some((state, title)) = head {
                    lone.push(check_item(id, state, title));
                }
                continue;
            }
            // newest first, as the person reads it
            parts.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
            let title = match head {
                Some((state, title)) => format!("task {id} · {} · {title}", super::short_state(state)),
                None => format!("task {id}"),
            };
            phases.push(serde_json::json!({ "id": id, "title": title, "items": parts }));
        }
        phases.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
        lone.sort_by_key(|p| std::cmp::Reverse(number(&p["id"])));
        if !lone.is_empty() {
            // alone, an untitled phase draws no row of its own
            let title = if phases.is_empty() { None } else { Some("other tasks") };
            phases.push(serde_json::json!({ "id": "tasks", "title": title, "items": lone }));
        }
        // a task's measurements in its line's note: "q6 12.5 → 7.25 ms (3)"
        // (poll 11)
        let mut measured = Vec::new();
        let _ = self.hub.metrics(&mut measured);
        for item in phases.iter_mut().flat_map(|p| p["items"].as_array_mut().into_iter().flatten()) {
            let id = number(&item["id"]);
            let said: Vec<String> = measured.iter().filter(|m| Some(m.task) == id).map(measure).collect();
            if said.is_empty() {
                continue;
            }
            let note = item["note"].as_str().into_iter().map(str::to_owned).chain(said).collect::<Vec<_>>().join(" · ");
            item["note"] = note.into();
        }
        Some(phases.into())
    }

    /// A poll's seg clicked: its card is the one over the composer, the
    /// others put off till theirs is clicked; where its post is.
    fn bring(&mut self, id: i64) -> usize {
        let others: Vec<i64> = self.ballots().into_iter().map(|(b, ..)| b).filter(|&b| b != id).collect();
        self.put_off.extend(others);
        self.put_off.remove(&id);
        self.poll_at(id)
    }

    /// Where poll `id` is in the stream: the post that opened it, or
    /// the stream's end when that post is not drawn, as view() leaves it
    /// out past the last SHOWN entries. A post the filter hides
    /// is counted as everything shows, as goto then shows everything.
    fn poll_at(&self, id: i64) -> usize {
        let end = self.entries.len().saturating_sub(1);
        let Some(post) = (0..self.entries.len()).rev().find(|&i| opened(&self.entries[i].text) == Some(id)) else { return end };
        let all = !self.visible(&self.entries[post]);
        let seen = |e: &super::Entry| if all { !e.hidden && !matches!(e.kind, Kind::Ask(_)) } else { self.visible(e) };
        let drawn = (0..self.entries.len()).rev().filter(|&i| seen(&self.entries[i])).take(SHOWN).any(|i| i == post);
        if drawn { post } else { end }
    }

    /// A poll card's Vote: the pick in the composer is the vote, now, with
    /// the why written after it if any (tern needs no /vote;
    /// the TUI's still asks the why), true; with no pick, false.
    pub(super) fn cast(&mut self) -> bool {
        let text = self.input.text();
        let mut it = text.strip_prefix("/vote ").unwrap_or_default().splitn(3, ' ');
        let (Some(Ok(id)), Some(pick)) = (it.next().map(str::parse::<i64>), it.next().filter(|p| !p.is_empty())) else {
            return false;
        };
        let (pick, why) = (pick.to_owned(), self.unmarked(it.next().unwrap_or_default().trim().to_owned()));
        let mut out = String::new();
        match self.hub.vote(id, &self.opts.human, &pick, &why, &mut out) {
            Ok(voted) => {
                // refused (closed meanwhile, or a why it needs), the pick
                // and the why stay to mend
                // voted, the cards a seg click put aside come back
                if voted {
                    self.input.set(String::new());
                    self.pasted.clear();
                    self.put_off.clear();
                }
                self.info(out);
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
        true
    }

    /// Whether the composer's text is the why in the card over it.
    fn why_open(&self) -> bool {
        let shown = self.ballots().into_iter().map(|(id, ..)| id).find(|id| !self.put_off.contains(id));
        self.voting().is_some_and(|(id, _)| shown == Some(id))
    }

    /// The pick being voted in the composer, "/vote N n ": the poll and the
    /// prefix's length in bytes, the why after it.
    pub(super) fn voting(&self) -> Option<(i64, usize)> {
        let text = self.input.text();
        let (n, rest) = text.strip_prefix("/vote ")?.split_once(' ')?;
        let (pick, _) = rest.split_once(' ')?;
        let id = n.parse().ok().filter(|_| !pick.is_empty())?;
        Some((id, "/vote ".len() + n.len() + pick.len() + 2))
    }

    /// A card for each open poll the person has not voted on, with its id:
    /// a box as omp's ask, its options a list, the one picked
    /// in the composer marked, and whether that is None of these; Vote
    /// votes it.
    fn ballots(&self) -> Vec<(i64, Node<Msg>, bool)> {
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut cards = Vec::new();
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(id) = id.parse::<i64>() else { continue };
            options.clear();
            if !self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) {
                continue;
            }
            let choices: Vec<serde_json::Value> =
                options.iter().enumerate().map(|(n, o)| serde_json::json!({ "value": (n + 1).to_string(), "label": o })).collect();
            let prefix = format!("/vote {id} ");
            let picked = self.input.text().strip_prefix(&prefix).and_then(|r| r.split(' ').next()).filter(|n| !n.is_empty());
            let mut card = ui::questions()
                .key(format!("poll{id}"))
                // one question: no "1 of 1" bar and no foot, the why field
                // and Vote under it instead (SHEET)
                .role("collab.poll")
                .prop(
                    "items",
                    serde_json::json!([{
                        "id": id.to_string(), "prompt": question, "choices": choices, "required": true,
                        "description": format!("poll {id} · {voted} voted"),
                    }]),
                )
                .on_change(move |c| Msg::Vote(id, c.value.as_str().unwrap_or_default().to_owned()));
            if let Some(n) = picked {
                card = card.prop("answers", serde_json::json!({ id.to_string(): n }));
            }
            let none = picked.and_then(|n| n.parse::<usize>().ok()).and_then(|n| options.get(n.wrapping_sub(1))).is_some_and(|o| o == crate::hub::NONE);
            cards.push((id, card.into(), none));
        }
        cards
    }

    /// The main checkout's branch and the tasks in review, read again with
    /// `stale`, on either screen.
    pub(super) fn refresh_git(&mut self) {
        self.head = head(&self.paths.root);
        self.reviews = self.in_review();
    }

    /// The tasks in review, each with what its commit (the one done, else
    /// the owner's branch) changes against the main checkout. Runs git:
    /// read with `stale`, not on every frame.
    pub(super) fn in_review(&self) -> Vec<(i64, String, String)> {
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut out = Vec::new();
        for (id, state, _) in board.lines().filter_map(board_item) {
            let (Ok(id), Some((owner, _))) = (id.parse::<i64>(), state.split_once(", in review")) else { continue };
            let commit = self.hub.done_at(id).unwrap_or_else(|| format!("collab/{}", owner.trim_start_matches('@')));
            let stat = crate::server::git(&self.paths.root, &["diff", "--numstat", &format!("HEAD...{commit}")]).map(|o| numstat(&o)).unwrap_or_default();
            out.push((id, commit, stat));
        }
        out
    }

    /// Task `id`'s change for the Diff panel, a file at a time: read from
    /// git once, as it opens.
    pub(super) fn open_diff(&mut self, id: i64) {
        let Some((_, commit, _)) = self.reviews.iter().find(|r| r.0 == id) else { return };
        let out = crate::server::git(&self.paths.root, &["diff", &format!("HEAD...{commit}")]).unwrap_or_default();
        // notes on an earlier done of it: its lines are others now
        self.notes.retain(|x| x.task != id || x.commit == *commit);
        self.diff = Some((Some(id), format!("task {id}"), split_diff(&out), 0));
        self.panel = Some((Panel::Diff, 0));
    }

    /// A line of a task's diff picked: a note on it is written in the
    /// panel's field, the composer's draft put aside meanwhile. A hunk's
    /// head takes none.
    pub(super) fn note_on(&mut self, row: usize) {
        let Some((Some(_), _, files, pick)) = &self.diff else { return };
        if !files.get(*pick).is_some_and(|(_, patch, _)| patch_rows(patch).get(row).is_some_and(|r| r.1.is_some())) {
            return;
        }
        self.note_at(row);
    }

    /// A note on row `row` is written in the open panel's field, the
    /// composer's draft put aside meanwhile.
    pub(super) fn note_at(&mut self, row: usize) {
        let draft = match self.noting.take() {
            Some((_, draft)) => draft,
            None => self.input.text().to_owned(),
        };
        self.input.clear();
        self.noting = Some((row, draft));
    }

    /// Enter in the note's field: the note goes on its line, for the
    /// task's next /review; the draft comes back.
    pub(super) fn add_note(&mut self) {
        let text = self.input.text().trim().to_owned();
        // a plan's row: its notes in row order
        if let (Some((Panel::Plan, _)), Some((row, _)), Some((_, notes))) = (self.panel, &self.noting, &mut self.plan) {
            if !text.is_empty() {
                let at = notes.partition_point(|n| n.0 <= *row);
                notes.insert(at, (*row, text));
            }
            return self.drop_note();
        }
        if let (Some((row, _)), Some((Some(task), _, files, pick))) = (&self.noting, &self.diff)
            && let Some((path, patch, _)) = files.get(*pick)
            && let Some((mark, Some(n), _)) = patch_rows(patch).get(*row).cloned()
            && !text.is_empty()
            // a task no longer in review takes no note: its /review would drop it
            && let Some(commit) = self.reviews.iter().find(|r| r.0 == *task).map(|r| r.1.clone())
        {
            let at = if mark == '-' { format!("{path}:{n} (a line taken out)") } else { format!("{path}:{n}") };
            self.notes.push(super::DiffNote { task: *task, commit, path: path.clone(), row: *row, at, text });
        }
        self.drop_note();
    }

    /// Review on plan post `i`: the Plan panel, with the notes written on
    /// it before; another plan's go.
    pub(super) fn open_plan(&mut self, i: usize) {
        if self.plan.as_ref().is_none_or(|p| p.0 != i) {
            self.plan = Some((i, Vec::new()));
        }
        self.panel = Some((Panel::Plan, 0));
    }

    /// Under a plan, or the notice that it waits: Approve at once while
    /// the person has not answered it (semih #6493), Review to note its rows.
    fn plan_buttons(&self, p: usize) -> Node<Msg> {
        let review = ui::button("Review").key("review").size(ui::ButtonSize::Sm).on_click(Msg::Plan(p));
        let row = ui::row().key("plan");
        if self.plan_waiting(p) {
            // tern's own approval card, as a member's permission ask has
            // (tern docs elements/work): Send back opens the plan for a note
            let e = &self.entries[p];
            let ask = ui::node("tool")
                .key("approve")
                .prop("name", "plan")
                .prop("title", format!("@{}'s plan #{}", e.who, e.post))
                .prop("status", "ask")
                .prop("confirm", "card")
                .prop("ask", serde_json::json!({ "allow": "Approve", "deny": "Send back", "always": false }))
                .on_action("allow", Msg::PlanApprove(p))
                .on_action("deny", Msg::Plan(p));
            return ui::col().key("plan").child(ask).child(row.child(review)).into();
        }
        let answered = self.entries.iter().any(|x| x.kind == Kind::Mine && answers(&x.detail) == Some(self.entries[p].post));
        let row = if answered {
            row
        } else {
            row.child(ui::button("Approve").key("approve").variant(ui::ButtonVariant::Primary).size(ui::ButtonSize::Sm).on_click(Msg::PlanApprove(p)))
        };
        row.child(review).into()
    }

    /// Plan entry `p` waits for the person: collab's plan.user notice said
    /// so, not a mention of them, and they have not answered it yet.
    pub(super) fn plan_waiting(&self, p: usize) -> bool {
        let e = &self.entries[p];
        self.waiting_plans.contains(&e.post)
            && e.post > 0
            && e.text.starts_with("[plan] ")
            && !self.entries.iter().any(|x| x.kind == Kind::Mine && answers(&x.detail) == Some(e.post))
    }

    /// The Plan panel's verdict: one post to the plan's author answering
    /// it, each noted row quoted with its note; Send back needs a note.
    pub(super) fn plan_verdict(&mut self, ok: bool) {
        // a note written but not yet added goes with them
        if self.noting.is_some() {
            self.add_note();
        }
        let Some((i, notes)) = self.plan.take_if(|p| ok || !p.1.is_empty()) else { return };
        let e = &self.entries[i];
        let rows = plan_rows(&e.detail);
        let mut text = format!("@{} re://{}", e.who, e.post);
        if ok {
            text.push_str(if notes.is_empty() { " approved." } else { " approved, with notes:" });
        }
        for (row, note) in &notes {
            let quoted: String = rows.get(*row).into_iter().flat_map(|r| r.lines()).map(|l| format!("> {l}\n")).collect();
            text.push_str(&format!("\n\n{quoted}{note}"));
        }
        // a plan from plan mode: approved, its author leaves plan mode
        let post = e.post;
        let text = self.plan_answer(post, ok, text);
        self.panel = None;
        self.drop_note();
        self.submit(&text);
    }

    /// The Plan panel: the plan's rows, a click on one writes a note on
    /// it, shown under it; Approve and Send back answer it.
    fn plan_panel(&self) -> Option<Node<Msg>> {
        let (i, notes) = self.plan.as_ref()?;
        let e = &self.entries[*i];
        let mut items: Vec<Node<Msg>> = Vec::new();
        for (n, row) in plan_rows(&e.detail).into_iter().enumerate() {
            let label = match row.trim_start().starts_with("```") {
                // a code block's lines, not its fences
                true => vec![Span::new(row.lines().filter(|l| !l.trim_start().starts_with("```")).collect::<Vec<_>>().join("\n")).style(ui::Token::Code)],
                false => md_spans(&row),
            };
            items.push(ui::item(label).key(format!("l{n}")).on_click(Msg::PlanLine(n)).into());
            for (k, (_, note)) in notes.iter().filter(|x| x.0 == n).enumerate() {
                items.push(ui::item(note.clone()).key(format!("n{n}.{k}")).disabled(true).prop("icon", "pen").prop("tone", "warning").into());
            }
        }
        let mut lines = ui::list().key("lines").prop("grow", 1).children(items);
        if let Some((row, _)) = self.noting {
            lines = lines.selected(format!("layer.plan.body.lines.l{row}"));
        }
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(lines);
        if let Some((row, _)) = self.noting {
            let field = ui::editor()
                .key("note")
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(format!("A note on line {}: Enter adds it, Esc drops it", row + 1))
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(|t| Msg::Send(t.to_owned()))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len));
            body = body.child(field);
        }
        let with = match notes.len() {
            0 => String::new(),
            1 => " · 1 note".to_owned(),
            n => format!(" · {n} notes"),
        };
        let acts = ui::row()
            .key("acts")
            .gap(ui::Gap::Sm)
            .child(ui::button(format!("Approve{with}")).key("ok").on_click(Msg::PlanVerdict(true)))
            .child(ui::button(format!("Send back{with}")).key("back").disabled(notes.is_empty()).on_click(Msg::PlanVerdict(false)));
        Some(
            ui::overlay()
                .key("plan")
                .head(format!("Plan · @{} · #{}", e.who, e.post))
                .size(ui::OverlaySize::Full)
                .modal(true)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                .child(body.child(acts))
                .end(close_x())
                .into(),
        )
    }

    /// Esc in the note's field, or the panel closed: no note, the draft back.
    pub(super) fn drop_note(&mut self) {
        if let Some((_, draft)) = self.noting.take() {
            self.input.set(draft);
        }
    }

    /// The branch seg's click: the Branch panel, read from git once as it
    /// opens; or none when it already shows.
    pub(super) fn open_branch(&mut self) {
        if self.panel.is_some_and(|(p, _)| p == Panel::Branch) {
            self.panel = None;
            return;
        }
        let out = crate::server::git(&self.paths.root, &["log", "-20", "--format=%H%x1f%h%x1f%an%x1f%ct%x1f%s"]).unwrap_or_default();
        let mut full = Vec::new();
        let mut commits: Vec<super::Commit> = out
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(5, '\x1f').map(str::to_owned);
                full.push(f.next()?);
                Some([f.next()?, f.next()?, f.next()?, f.next()?])
            })
            .collect();
        // whose each is: every git author is the person, but collab's merge
        // notices say whose branch brought which commits
        let mut merges = Vec::new();
        let _ = self.hub.write(|s| s.merges(40, &mut merges));
        let mut left = commits.len();
        for (m, about) in &merges {
            if left == 0 {
                break;
            }
            // whose, from what it is about; from its text before collab kept that
            let Some((who, range)) = m
                .strip_prefix("merged collab/")
                .and_then(|r| r.split_once(" into "))
                .and_then(|(w, r)| Some((about.actor.as_deref().unwrap_or(w), r.split_once(" (")?.1.split_once(')')?.0)))
            else {
                continue;
            };
            let brought = crate::server::git(&self.paths.root, &["rev-list", range]).unwrap_or_default();
            let mut listed = false;
            for h in brought.lines() {
                if let Some(i) = full.iter().position(|f| f == h) {
                    listed = true;
                    if !commits[i][1].starts_with('@') {
                        commits[i][1] = format!("@{who}");
                        left -= 1;
                    }
                }
            }
            // a merge older than every listed commit: the rest are older still,
            // even with a commit no merge brought among them
            if !listed && !brought.is_empty() {
                break;
            }
        }
        // what each member changed and did not commit yet
        let dirty = self
            .agents
            .iter()
            .filter(|a| !a.removed)
            .filter_map(|a| Some((a.name.clone(), crate::server::git(&a.dir, &["status", "--porcelain"])?.lines().count())))
            .collect();
        // the main checkout's own state in the head
        let status = crate::server::git(&self.paths.root, &["status", "--porcelain=v2", "--branch"]).unwrap_or_default();
        self.log = Some((commits, dirty, checkout_state(&self.head, &status)));
        // whose each pull request is: on GitHub every one is the person's
        let mut said = Vec::new();
        let _ = self.hub.write(|s| s.prs(20, &mut said));
        self.prs = said
            .into_iter()
            .filter_map(|(body, at, about)| {
                let (who, rest) = body.strip_prefix('@')?.split_once(" opened PR #")?;
                let who = about.actor.as_deref().unwrap_or(who);
                let (n, url) = rest.split_once(": ")?;
                // unix seconds, said short as the commits' are
                let when = at.map_or(String::new(), |t| t.timestamp().to_string());
                Some([n.to_owned(), who.to_owned(), url.to_owned(), when])
            })
            .collect();
        // each one's title and state from gh, in the background: one merged or
        // closed is not read again, nor one still being read; each shows as
        // soon as it is read; without gh the rows stay as they are
        let urls: Vec<String> =
            self.prs.iter().map(|p| p[2].clone()).filter(|u| !self.pr_reading.contains(u) && self.pr_seen.get(u).is_none_or(|(_, s)| s == "OPEN")).collect();
        if let Some(tx) = self.tx.clone().filter(|_| !urls.is_empty()) {
            self.pr_reading.extend(urls.iter().cloned());
            let root = self.paths.root.clone();
            let _ = std::thread::Builder::new().name("prs".into()).spawn(move || {
                for url in urls {
                    let read = std::process::Command::new("gh")
                        .args(["pr", "view", &url, "--json", "title,state", "--jq", r#".state + "\t" + .title"#])
                        .current_dir(&root)
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .and_then(|o| {
                            let out = String::from_utf8(o.stdout).ok()?;
                            let (state, title) = out.trim_end().split_once('\t')?;
                            Some((title.to_owned(), state.to_owned()))
                        });
                    let _ = tx.send(Ev::Pr(url, read));
                }
            });
        }
        self.panel = Some((Panel::Branch, 0));
        // the first member's change in the preview, as the picker opens on it
        self.branch_all = false;
        let first = self.agents.iter().find(|a| !a.removed).map(|a| format!("m:{}", a.name)).unwrap_or_default();
        self.pick_branch_row(&first);
    }

    /// A row picked in the Branch picker: a member's or a commit's change
    /// read once into the preview; a pull request's summary needs none;
    /// "c:more" lists every commit.
    pub(super) fn pick_branch_row(&mut self, id: &str) {
        if id == "c:more" {
            self.branch_all = true;
            return;
        }
        self.branch_pick = id.to_owned();
        let out = if let Some(name) = id.strip_prefix("m:") {
            let Some(a) = self.agents.iter().find(|a| a.name == name && !a.removed) else { return };
            let main = crate::server::git(&self.paths.root, &["rev-parse", "HEAD"]).unwrap_or_default();
            let base = crate::server::git(&a.dir, &["merge-base", &main, "HEAD"]).unwrap_or(main);
            let mut out = crate::server::git(&a.dir, &["diff", &base]).unwrap_or_default();
            // its new files not added yet too, as its row counts them;
            // --no-index exits 1 on a difference, so git() would drop it;
            // -z: a name as it is, not quoted
            for path in
                crate::server::git(&a.dir, &["ls-files", "-z", "--others", "--exclude-standard"]).unwrap_or_default().split('\0').filter(|p| !p.is_empty())
            {
                if let Ok(o) = std::process::Command::new("git").arg("-C").arg(&a.dir).args(["diff", "--no-index", "--", "/dev/null", path]).output() {
                    out.push('\n');
                    out.push_str(&String::from_utf8_lossy(&o.stdout));
                }
            }
            out
        } else if let Some(hash) = id.strip_prefix("c:") {
            crate::server::git(&self.paths.root, &["show", "--format=", hash]).unwrap_or_default()
        } else {
            String::new()
        };
        self.diff = Some((None, id.to_owned(), split_diff(&out), 0));
    }

    /// What /copy offers, newest first: the stream's last COPY_SHOWN
    /// messages and shell commands, each followed by the code blocks, links
    /// and commit shas in it; each its id, icon, label and the text copied.
    pub(super) fn copy_rows(&self) -> Vec<(String, &'static str, String, String)> {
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
    fn copy_picker(&self) -> Node<Msg> {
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
    pub(super) fn pick_context(&mut self, name: &str, ask: bool) {
        self.context_pick = name.to_owned();
        let Some(a) = self.agents.iter_mut().find(|a| !a.removed && a.name == name) else {
            return;
        };
        if !ask || a.context_waits() {
            return;
        }
        if let Err(e) = a.ask_context() {
            self.error(format!("could not reach @{name}: {e}"));
        }
    }

    /// The /context picker, as the Branch one: the members, each with how
    /// full its context is; the picked one's last /context table in the
    /// preview, and whether a newer one waits for its turn to end.
    fn context_picker(&self) -> Node<Msg> {
        use ui::{BadgeSpec, PickerItem, Tone};
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let items: Vec<PickerItem> = members
            .iter()
            .map(|a| {
                let mut item = PickerItem::new(&a.name, format!("@{}", a.name));
                item.mark = Some(serde_json::json!({"text": a.name, "seed": a.name}));
                if a.window > 0 {
                    item.detail = Some(format!("{}K of {}K tokens", a.context / 1000, a.window / 1000).into());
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
            let saved = self.usages.get(&a.name);
            let wait = match a.status {
                Status::NotStarted | Status::Exited => Some(format!("@{} is not running: it has no context", a.name)),
                // a saved table is shown meanwhile, brought to now
                _ if saved.is_some() => None,
                _ if a.window > 0 => {
                    Some(format!("{}K of {}K tokens; its table by category comes once @{}'s turn ends", a.context / 1000, a.window / 1000, a.name))
                }
                _ => Some(format!("its table by category comes once @{}'s turn ends", a.name)),
            };
            if let Some(w) = wait {
                preview.push(ui::empty(w).key("wait").into());
            }
            if let Some(u) = saved {
                preview.extend(context_rows(&super::live(u, a.context)));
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

    /// The /rewind panel, as omp's rewind selector: member `i`'s messages,
    /// newest first, each its time and first line; the picked one whole in
    /// the preview. Enter, or a click on a row, goes back to before it.
    /// The /model picker: the models member `i` can switch to, the one it
    /// is on picked and marked.
    fn model_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let on = a.model.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = super::MODELS
            .iter()
            .map(|&m| {
                let mut item = PickerItem::new(m, m);
                let mut detail = match m {
                    "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                    _ => String::new(),
                };
                if m == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                item.icon = Some(if m == on { "check" } else { "cpu" }.into());
                item
            })
            .collect();
        ui::picker()
            .key("model")
            .size(ui::PickerSize::Md)
            .title(format!("Model · @{}", a.name))
            .subtitle(format!("Runs on {}; a switch starts its prompt cache cold", self.model_of(i)))
            .icon("cpu")
            .noun("models")
            .items(items)
            .selected(on.to_owned())
            .on_activate(|id| Msg::Model(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    /// The Members window, as omp's model selector (semih #4742, #4779):
    /// the members in the rail at the left, each by its avatar and a dot
    /// of its state; the picked one's models as rows, the one it runs on
    /// checked; in the preview its effort, its glyph and name over the
    /// levels by name, default then low to max, its own lit (semih #6052),
    /// over its row (state, task, context, spend). A click switches at once.
    fn members_picker(&self) -> Node<Msg> {
        use ui::{PickerItem, Scope};
        let members: Vec<(usize, &Agent)> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        let picked = members.iter().find(|(_, a)| Some(&a.name) == self.crew.as_ref()).or(members.first()).copied();
        let scopes: Vec<Scope> = members
            .iter()
            .map(|(_, a)| {
                let dot = match a.status {
                    Status::Working => ui::Tone::Success,
                    Status::Asking => ui::Tone::Warning,
                    Status::Exited => ui::Tone::Error,
                    Status::Idle | Status::NotStarted => ui::Tone::Muted,
                };
                Scope {
                    id: a.name.clone(),
                    label: format!("@{}", a.name),
                    mark: Some(serde_json::json!({ "text": a.name })),
                    dot: Some(dot),
                    ..Default::default()
                }
            })
            .collect();
        let mut picker = ui::picker()
            .key("members")
            .size(ui::PickerSize::Lg)
            .title("Members")
            .icon("users")
            .noun("models")
            .scopes(scopes)
            .on_action_with("scope", |a| Msg::Crew(a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned()))
            .on_action("close", Msg::ClosePanel);
        let Some((i, a)) = picked else {
            return picker.empty("no members").into();
        };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = super::MODELS
            .iter()
            .map(|&m| {
                let mut item = PickerItem::new(m, m);
                if m == "default" {
                    item.detail = Some(self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")).into());
                    item.icon = Some("settings".into());
                } else {
                    item.mark = Some(serde_json::json!({ "text": m, "icon": "provider:anthropic" }));
                }
                item
            })
            .collect();
        // the levels by name in a row of buttons, the member's lit, under
        // its glyph and name (semih #6052: the slider's 0-5 said nothing)
        let named = if effort == "default" { "default, Claude Code's own" } else { effort };
        let mut head = ui::row().key("effort-head").gap(ui::Gap::Sm);
        if effort != "default" {
            head = head.child(ui::effort(effort));
        }
        let head = head.child(ui::text(vec![ui::span("Effort · ").style(ui::Token::Muted), ui::span(named).style(ui::Token::Strong)]));
        // default first, then low .. max, as small joined buttons so the six
        // fit the preview (semih #6062); each in its level's color, gray
        // blue purple magenta pink orange, the member's pressed and filled
        // with it (collab.css, semih #6070)
        let tabs = std::iter::once(&"default").chain(&super::EFFORTS[..super::EFFORTS.len() - 1]).fold(
            ui::buttons().key("effort").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Effort"),
            |b, &e| {
                let button = ui::button(e).key(e).role(format!("collab.effort.{e}")).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm);
                b.child(button.on(e == effort).on_click(Msg::SetEffort(i, e.to_owned())))
            },
        );
        let pick = ui::col().key("effort-pick").child(head).child(tabs);
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        picker = picker
            .scope(a.name.clone())
            .subtitle(format!("@{} runs on {} at {effort} effort; a click switches it", a.name, self.model_of(i)))
            .items(items)
            .current(vec![model.to_owned()])
            .selected(model.to_owned())
            .on_select(move |m| Msg::SetModel(i, m.to_owned()))
            .child(ui::col().key("member").gap(ui::Gap::Sm).child(pick).child(self.agent_row(a, &board)));
        picker.into()
    }

    /// The /effort picker, as omp's thinking selector: the levels member
    /// `i` can think at, each with a bar of its depth (default none), the
    /// one it is at picked and marked.
    fn effort_picker(&self, i: usize) -> Node<Msg> {
        use ui::{PickerColumn, PickerItem};
        let a = &self.agents[i];
        let on = a.effort.as_deref().unwrap_or("default");
        let levels = super::EFFORTS.len() - 1;
        let items: Vec<PickerItem> = super::EFFORTS
            .iter()
            .enumerate()
            .map(|(n, &e)| {
                let mut item = PickerItem::new(e, e);
                let mut detail = if e == "default" { "Claude Code's own".to_owned() } else { String::new() };
                if e == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                if e != "default" {
                    item.facts.insert("depth".into(), ((n + 1) as f64 / levels as f64).into());
                }
                item.icon = Some(if e == on { "check" } else { "brain" }.into());
                item
            })
            .collect();
        ui::picker()
            .key("effort")
            .size(ui::PickerSize::Md)
            .title(format!("Effort · @{}", a.name))
            .subtitle("How hard it thinks: more is slower and costs more; its prompt cache stays".to_owned())
            .icon("brain")
            .noun("levels")
            .items(items)
            .columns(vec![PickerColumn { id: "depth".into(), format: Some(ui::ColumnFormat::Bar), ..Default::default() }])
            .selected(on.to_owned())
            .on_activate(|id| Msg::Effort(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    fn rewind_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let items: Vec<PickerItem> = (0..a.turns.len())
            .rev()
            .map(|k| {
                let t = &a.turns[k];
                let mut item = PickerItem::new(k.to_string(), format!("{} · {}", t.at, super::first_line(&t.text)));
                item.icon = Some("history".into());
                item
            })
            .collect();
        let picked = self.rewind_pick.parse::<usize>().ok().filter(|&k| k < a.turns.len()).or(a.turns.len().checked_sub(1));
        let preview: Node<Msg> = match picked {
            Some(k) => ui::code(a.turns[k].text.clone()).key("text").into(),
            None => ui::empty("no message to go back to").key("none").into(),
        };
        ui::picker()
            .key("rewind")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title(format!("Rewind @{}", a.name))
            .subtitle("Back to before a message; files stay as they are".to_owned())
            .icon("history")
            .noun("messages")
            .items(items)
            .selected(picked.map(|k| k.to_string()).unwrap_or_default())
            .on_select(|id| Msg::RewindPick(id.to_owned()))
            .on_activate(|id| Msg::Rewind(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .child(preview)
            .into()
    }

    /// The Branch panel, as tern's picker: the
    /// members' branches, the main checkout's last commits (the first few,
    /// "N more" for the rest) and the pull requests members opened, each a
    /// row of an avatar or icon, badges for its state and aligned columns
    /// for whose and when; the picked one's change, or a pull request's
    /// summary, in the preview beside; Merge for a branch that waits.
    fn branch_picker(&self) -> Node<Msg> {
        use std::collections::BTreeMap;
        use ui::{BadgeSpec, OrderEntry, PickerAction, PickerColumn, PickerItem, Tone};
        let (commits, dirty, head) = match &self.log {
            Some((c, d, h)) => (c.as_slice(), Some(d), h.as_str()),
            None => (&[][..], None, self.head.as_str()),
        };
        let now = chrono::Utc::now().timestamp();
        let age = |at: &str| at.parse::<i64>().map_or(String::new(), |t| short_age(now - t));
        let badge = |text: String, tone: Tone| BadgeSpec::new(text).tone(tone);
        let facts = |pairs: &[(&str, String)]| -> BTreeMap<String, serde_json::Value> {
            pairs.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| ((*k).to_owned(), serde_json::json!(v))).collect()
        };
        let ready = self.hub.ready();
        let mut items = Vec::new();
        let mut order = Vec::new();
        // the members' branches: what each did, ahead and behind, not committed, ready
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).collect();
        order.push(OrderEntry::Group { group: "members".into(), label: "Members".into(), count: Some(members.len() as u64) });
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let tasks: Vec<_> = board.lines().filter_map(board_item).collect();
        for a in members {
            let id = format!("m:{}", a.name);
            let me = format!("@{}", a.name);
            let mut item = PickerItem::new(&id, me.clone());
            // what it works on, not its branch, which is its tooltip:
            // the task it holds, else the one it reviews
            let held: Vec<_> = tasks.iter().filter(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())).collect();
            let reviews = tasks.iter().find(|(_, state, _)| state.ends_with(&format!("in review by {me}")));
            let holds = held.first();
            item.detail = Some(
                match (holds, reviews) {
                    // more than one: how many more
                    (Some((n, _, title)), _) if held.len() > 1 => format!("task {n} · {} +{}", part_of(title).1, held.len() - 1),
                    (Some((n, _, title)), _) => format!("task {n} · {}", part_of(title).1),
                    (None, Some((n, state, _))) => format!("reviews task {n} of {}", state.split(',').next().unwrap_or_default()),
                    (None, None) => "no task".into(),
                }
                .into(),
            );
            // the tooltip: its branch, then each task it holds and the one it
            // reviews in full, as a narrow row cuts the detail short
            let mut tip = format!("collab/{}", a.name);
            for (n, _, title) in &held {
                tip.push_str(&format!("\ntask {n} · {}", part_of(title).1));
            }
            if let Some((n, state, _)) = reviews {
                tip.push_str(&format!("\nreviews task {n} of {}", state.split(',').next().unwrap_or_default()));
            }
            item.title = Some(tip);
            if let Some((_, by)) = holds.and_then(|(_, state, _)| state.split_once(", in review by ")) {
                item.badges.push(badge(format!("review {by}"), Tone::Info));
            }
            // one it holds and one it reviews: the review as a badge
            if let (Some(_), Some((n, _, _))) = (holds, reviews) {
                item.badges.push(badge(format!("reviews {n}"), Tone::Info));
            }
            item.mark = Some(serde_json::json!({"text": a.name, "seed": a.name}));
            let (ahead, behind) = self.branches.get(&a.name).copied().unwrap_or_default();
            if ahead > 0 {
                item.badges.push(badge(format!("↑{ahead}"), Tone::Success));
            }
            if behind > 0 {
                item.badges.push(badge(format!("↓{behind}"), Tone::Warning));
            }
            if let Some(&n) = dirty.and_then(|d| d.get(&a.name)).filter(|&&n| n > 0) {
                item.badges.push(badge(format!("{n} edited"), Tone::Warning));
            }
            if ready.iter().any(|(n, _)| *n == a.name) {
                item.badges.push(badge("ready".into(), Tone::Success));
            }
            if item.badges.is_empty() {
                // a state, not whose: by its name, not in the who column
                item.badges.push(badge("up to date".into(), Tone::Muted));
            }
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        // the main checkout's last commits: whose, which task, how long ago
        order.push(OrderEntry::Group { group: "commits".into(), label: "Recent commits".into(), count: Some(commits.len() as u64) });
        let shown = if self.branch_all { commits.len() } else { commits.len().min(COMMITS_SHOWN) };
        for [hash, who, when, subject] in &commits[..shown] {
            let id = format!("c:{hash}");
            let (subject, task) = commit_parts(subject);
            let mut item = PickerItem::new(&id, subject);
            item.icon = Some("git-commit".into());
            item.facts = facts(&[("who", task.map_or(who.clone(), |t| format!("{who} · {t}"))), ("when", age(when))]);
            item.title = Some(hash.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        if shown < commits.len() {
            let mut more = PickerItem::new("c:more", format!("{} more", commits.len() - shown));
            more.icon = Some("chevron-down".into());
            order.push(OrderEntry::Item("c:more".into()));
            items.push(more);
        }
        // the pull requests members opened, out on GitHub: last
        if !self.prs.is_empty() {
            order.push(OrderEntry::Group { group: "prs".into(), label: "Pull requests".into(), count: Some(self.prs.len() as u64) });
        }
        for [n, who, url, when] in &self.prs {
            let id = format!("p:{n}");
            let (title, state) = self.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (pr_title(t, who), s.to_lowercase()));
            let mut item = PickerItem::new(&id, if title.is_empty() { format!("#{n}") } else { format!("#{n} {title}") });
            item.icon = Some("git-pull-request".into());
            if !state.is_empty() {
                let tone = match state.as_str() {
                    "open" => Tone::Success,
                    "merged" => Tone::Accent,
                    _ => Tone::Error,
                };
                item.badges.push(badge(state, tone));
            }
            item.facts = facts(&[("who", format!("@{who}")), ("when", age(when))]);
            item.title = Some(url.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        let columns = vec![
            PickerColumn { id: "who".into(), priority: Some(2.0), ..Default::default() },
            PickerColumn { id: "when".into(), format: Some(ui::ColumnFormat::Dim), priority: Some(1.0), min: Some(3), ..Default::default() },
        ];
        // Merge for a branch that waits for it, GitHub for a pull request
        let mut actions = Vec::new();
        if let Some(name) = self.branch_pick.strip_prefix("m:").filter(|n| ready.iter().any(|(r, _)| r == n)) {
            actions.push(PickerAction { id: "merge".into(), label: Some(format!("Merge @{name}")), primary: Some(true), ..Default::default() });
        }
        let (name, state) = head.split_once(" · ").unwrap_or((head, ""));
        ui::picker()
            .key("branch")
            // collab.css gives its preview, the code read there, half the sheet
            .role("collab.branch")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title(name.to_owned())
            .subtitle(state.to_owned())
            .icon("git-branch")
            .noun("rows")
            .items(items)
            .order(order)
            .columns(columns)
            .selected(self.branch_pick.clone())
            .actions(actions)
            .on_select(|id| Msg::BranchPick(id.to_owned()))
            .on_activate(|id| Msg::BranchPick(id.to_owned()))
            .on_action("merge", Msg::BranchMerge)
            .on_action("close", Msg::ClosePanel)
            .child(self.branch_preview())
            .into()
    }

    /// The Branch picker's preview: the picked branch's or commit's change,
    /// file by file, or a pull request's summary with its link.
    fn branch_preview(&self) -> Node<Msg> {
        if let Some(n) = self.branch_pick.strip_prefix("p:") {
            let Some([_, who, url, _]) = self.prs.iter().find(|p| p[0] == n) else { return ui::empty("").key("none").into() };
            let (title, state) = self.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (pr_title(t, who), s.to_lowercase()));
            return ui::col()
                .key("pr")
                .gap(ui::Gap::Sm)
                .child(ui::text(ui::span(format!("#{n} {title}")).style(ui::Token::Strong)).key("title"))
                .child(ui::text(if state.is_empty() { format!("@{who}") } else { format!("@{who} · {state}") }).key("who"))
                .child(ui::text(ui::span(url.clone()).href(url.clone())).key("url"))
                .into();
        }
        let files = self.diff.as_ref().map_or(&[][..], |d| d.2.as_slice());
        if files.is_empty() {
            let what = if self.branch_pick.starts_with("m:") { "Nothing changed against the main checkout" } else { "This commit changes no file" };
            return ui::empty(what).key("none").into();
        }
        // each file's name over its change
        let diffs = files.iter().enumerate().map(|(i, (path, patch, lines))| {
            let name = ui::text(vec![ui::span(path.clone()).style(ui::Token::Path), ui::span(format!("  {lines}")).style(ui::Token::Dim)]).key("name");
            ui::col().key(i).gap(ui::Gap::Sm).child(name).child(ui::diff().key("d").text(patch.clone()).path(path.clone()))
        });
        ui::scroll().key("files").child(ui::col().key("list").gap(ui::Gap::Md).children(diffs)).into()
    }

    /// The Diff panel: the files at the left with their +/− lines, the
    /// picked one's diff at the right, Approve and Send back under them.
    fn diff_panel(&self) -> Option<Node<Msg>> {
        let (id, head, files, pick) = self.diff.as_ref()?;
        let items = files.iter().enumerate().map(|(n, (path, _, lines))| {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            ui::item(name.to_owned()).key(n).detail(dir.to_owned()).value(lines.clone())
        });
        let list = ui::list()
            .key("files")
            .selected(format!("layer.diff.body.split.files.{pick}"))
            .children(items)
            .on_select(|s| Msg::DiffFile(s.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)));
        let shown: Node<Msg> = match (files.get(*pick), *id) {
            // a task in review's lines, as omp's code review: a click on
            // one writes a note on it, shown under it
            (Some((path, patch, _)), Some(task)) => {
                let mut items: Vec<Node<Msg>> = Vec::new();
                for (n, (mark, num, text)) in patch_rows(patch).into_iter().enumerate() {
                    let Some(num) = num else {
                        items.push(ui::item(vec![Span::new(text).style("mono")]).key(format!("r{n}")).disabled(true).prop("tone", "info").into());
                        continue;
                    };
                    let tone = match mark {
                        '+' => "toolDiffAdded mono",
                        '-' => "toolDiffRemoved mono",
                        _ => "toolDiffContext mono",
                    };
                    let label = vec![Span::new(format!("{mark} ")).style(tone), Span::new(text).style("mono")];
                    // its own click: the list's select reaches collab only with the next key
                    items.push(
                        ui::item(label).key(format!("l{n}")).value(vec![Span::new(num.to_string()).style("muted mono")]).on_click(Msg::DiffLine(n)).into(),
                    );
                    for note in self.notes.iter().filter(|x| x.task == task && x.path == *path && x.row == n) {
                        items.push(
                            ui::item(note.text.clone()).key(format!("n{n}.{}", items.len())).disabled(true).prop("icon", "pen").prop("tone", "warning").into(),
                        );
                    }
                }
                let mut lines = ui::list().key("lines").role("omp.review.diff").prop("grow", 1).children(items);
                if let Some((row, _)) = self.noting {
                    lines = lines.selected(format!("layer.diff.body.split.lines.l{row}"));
                }
                lines.into()
            }
            (Some((path, patch, _)), None) => {
                ui::scroll().key("patch").prop("grow", true).child(ui::diff().key("d").text(patch.clone()).path(path.clone())).into()
            }
            (None, _) => ui::empty("No change against the main checkout").key("none").into(),
        };
        let split = ui::split().key("split").dir(ui::SplitDir::Row).sizes(vec![0.28, 0.72]).prop("grow", 1).child(list).child(shown);
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(split);
        // the note on the line picked, Enter adds it
        if let (Some((row, _)), Some((path, patch, _))) = (&self.noting, files.get(*pick)) {
            let at = patch_rows(patch).get(*row).and_then(|r| r.1).map_or(String::new(), |n| format!("{path}:{n}"));
            let field = ui::editor()
                .key("note")
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(format!("A note on {at}: Enter adds it, Esc drops it"))
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(|t| Msg::Send(t.to_owned()))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len));
            body = body.child(field);
        }
        // a task in review's verdict; a commit has none. Its notes go with
        // the note the composer then asks for
        if let Some(id) = *id {
            let noted = self.notes.iter().filter(|x| x.task == id).count();
            let with = match noted {
                0 => String::new(),
                1 => " · 1 note".to_owned(),
                n => format!(" · {n} notes"),
            };
            let acts = ui::row()
                .key("acts")
                .gap(ui::Gap::Sm)
                .child(ui::button(format!("Approve{with}")).key("ok").on_click(Msg::Review(id, "ok".into())))
                .child(ui::button(format!("Send back{with}")).key("back").on_click(Msg::Review(id, "back".into())));
            body = body.child(acts);
        }
        Some(
            ui::overlay()
                .key("diff")
                .head(format!("{head} · {} file{}", files.len(), if files.len() == 1 { "" } else { "s" }))
                .size(ui::OverlaySize::Full)
                .modal(true)
                .prop("actions", serde_json::json!({"outside": "close"}))
                .on_action("close", Msg::ClosePanel)
                // the buttons apart from the diff's box, not on its edge
                .child(body)
                .end(close_x())
                .into(),
        )
    }

    /// Whether `e` is the done notice of a task that waits for the person's
    /// own review, as no member can do it: theirs in My messages until they
    /// answer it, so it does not wait unseen (feedback #6639, alice #6675).
    pub(super) fn review_for_me(&self, e: &super::Entry) -> bool {
        e.topic == "done" && e.about.whom.as_deref() == Some(self.opts.human.as_str()) && self.review_of(e).is_some()
    }

    /// The review of the task a done notice is of, while it waits for one.
    pub(super) fn review_of(&self, e: &super::Entry) -> Option<&(i64, String, String)> {
        let task = done_task(e)?;
        let review = self.reviews.iter().find(|(id, ..)| *id == task)?;
        // a task sent back and done again: only its latest notice
        let at = format!(" finished task {} ", review.0);
        if self.entries.iter().rev().find(|x| x.topic == "done" && x.text.contains(&at)).is_some_and(|x| !std::ptr::eq(x, e)) {
            return None;
        }
        Some(review)
    }

    /// Whether a notice of collab's stays a card: one that went wrong (a
    /// review sent back, a merge refused), a done waiting for the person's
    /// review or with a png. The rest are lines on a rail.
    pub(super) fn boxed(&self, e: &super::Entry) -> bool {
        loud(e) == Some(ui::Token::Warning) || shot_of(e).is_some() || self.review_of(e).is_some()
    }

    /// A run of collab's notices as omp's steps: a line each on a hairline
    /// rail, its head and the task's title, cut to the line; one opens to
    /// its note. A dot of the notice's color: done for what went through,
    /// pending for what waits on someone until a later notice answers it,
    /// none for joins and claims.
    fn rail(&self, run: &[usize]) -> Node<Msg> {
        let mut t = ui::trace().key(run[0]).prop("variant", "rail").prop("chatPart", "notice");
        // joins and leaves next to each other are one line, "@a, @b left;
        // @a, @b joined": a restart is not six steps
        let mut crowd: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut crowd_at = 0;
        let said = |crowd: &[(&str, Vec<&str>)]| crowd.iter().map(|(verb, who)| format!("{} {verb}", who.join(", "))).collect::<Vec<_>>().join("; ");
        for &i in run {
            let e = &self.entries[i];
            if let Some((who, verb)) = presence(e) {
                if crowd.is_empty() {
                    crowd_at = i;
                }
                match crowd.last_mut() {
                    Some((v, names)) if *v == verb => names.push(who),
                    _ => crowd.push((verb, vec![who])),
                }
                continue;
            }
            if !crowd.is_empty() {
                t = t.line(ui::TraceLine::new(crowd_at.to_string(), said(&crowd)));
                crowd.clear();
            }
            // the head and the task's title; a quiet one (a task added or
            // claimed) as it is, "(part of 72)" no title
            let (head, title, _) = notice_parts(&e.text);
            let note = if loud(e).is_none() { String::new() } else { notice_note(&e.text) };
            // a done's text has no title: the task's own
            let title = done_task(e).and_then(|id| self.titles.get(&id)).map_or(title, String::as_str);
            let (text, rest) = match (loud(e), title.is_empty()) {
                (None, _) => {
                    let (first, rest) = e.text.split_once('\n').unwrap_or((&e.text, ""));
                    (first.to_owned(), rest)
                }
                (Some(_), false) => (format!("{head} · {title}"), note.as_str()),
                (Some(_), true) => match note.split_once('\n').unwrap_or((&note, "")) {
                    ("", rest) => (head.to_owned(), rest),
                    (first, rest) => (format!("{head} · {first}"), rest),
                },
            };
            let mut line = ui::TraceLine::new(i.to_string(), text);
            match loud(e) {
                Some(ui::Token::Success) => line = line.status("done"),
                // only while no later notice answered it
                Some(_) if !self.settled.contains(&e.post) => line = line.status("pending"),
                Some(_) => {}
                None => {}
            }
            t = t.line(line);
            // a done's "(the note); @x reviews it" without the parentheses
            let rest = rest.trim();
            let rest = match closing(rest) {
                Some(c) if e.topic == "done" && rest.starts_with('(') => format!("{}{}", &rest[1..c], &rest[c + 1..]),
                _ => rest.to_owned(),
            };
            if !rest.is_empty() {
                t = t.child(ui::md(rest).key(i.to_string()));
            }
        }
        if !crowd.is_empty() {
            t = t.line(ui::TraceLine::new(crowd_at.to_string(), said(&crowd)));
        }
        t.into()
    }

    /// A member's thoughts in a row as omp's: a line each on a rail, in
    /// italics, cut to the line, the first after who thought it; one opens
    /// to the whole of it.
    fn thoughts(&self, run: &[usize]) -> Node<Msg> {
        let mut t = ui::trace().key(run[0]).prop("variant", "rail").role("collab.thoughts");
        for (n, &i) in run.iter().enumerate() {
            let text = self.entries[i].text.trim();
            let first = text.lines().next().unwrap_or_default();
            let line = if n == 0 { format!("@{} · {first}", self.entries[i].who) } else { first.to_owned() };
            t = t.line(ui::TraceLine::new(i.to_string(), line));
            t = t.child(ui::md(text.to_owned()).key(i.to_string()));
        }
        t.into()
    }

    /// A done notice's card with a line chart of each measurement its task
    /// has more than one of, first to last, its "q6 12.5 → 7.25 ms (3)"
    /// under it: what the change did, before the review.
    fn with_metrics(&self, e: &super::Entry, mut card: ui::Card<Msg>) -> ui::Card<Msg> {
        let Some(task) = done_task(e) else { return card };
        let mut cache = self.measured.borrow_mut();
        let measured = cache.get_or_insert_with(|| {
            let mut m = Vec::new();
            let _ = self.hub.metrics(&mut m);
            m
        });
        for m in measured.iter().filter(|m| m.task == task && m.values.len() > 1) {
            let points: Vec<_> = m.values.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
            // small: a line in the card, not the card's bulk
            let mut chart = ui::chart(ui::ChartKind::Line).size(ui::Size::Sm).series(points).summary(measure(m)).last(true);
            if !m.unit.is_empty() {
                chart = chart.unit(m.unit.clone());
            }
            card = card.child(chart.key(format!("metric.{}", m.name)));
        }
        card
    }

    /// A done notice of a task still in review: its card's head gets the
    /// files its commit changes and Approve and Send back, which write
    /// /review in the composer for the note. In the stream, where the
    /// notice is, so nothing over the composer comes and goes.
    fn with_review(&self, e: &super::Entry, card: ui::Card<Msg>) -> ui::Card<Msg> {
        let Some((id, _, stat)) = self.review_of(e) else { return card };
        let card = if stat.is_empty() { card } else { card.meta(stat.clone()) };
        card.end(self.review_buttons(*id))
    }

    /// Diff, Approve and Send back for task `id` in review.
    fn review_buttons(&self, id: i64) -> ui::Row<Msg> {
        let picked = self
            .input
            .text()
            .strip_prefix("/review ")
            .and_then(|r| r.split_once(' '))
            .filter(|(n, _)| n.parse() == Ok(id))
            .map(|(_, r)| r.split(' ').next().unwrap_or_default());
        let button = |label: &str, verdict: &str| {
            let b = ui::button(label.to_owned()).key(verdict.to_owned()).on_click(Msg::Review(id, verdict.to_owned()));
            b.size(ui::ButtonSize::Sm).on(picked == Some(verdict))
        };
        // the change itself, file by file, before a verdict
        let diff = ui::button("Diff").key("diff").size(ui::ButtonSize::Sm).on_click(Msg::Diff(id));
        ui::row().key("review").gap(ui::Gap::Sm).child(diff).child(button("Approve", "ok")).child(button("Send back", "back"))
    }

    /// Entry `i` as a node: a message, a tool card or a notice line.
    fn node(&self, i: usize, continued: bool, latest: bool) -> Node<Msg> {
        let e = &self.entries[i];
        // each member's own colors, from its name: the same on every message
        let head = |m: ui::Message<Msg>, part: &str| {
            let m = m.key(i).prop("author", format!("@{}", e.who)).prop("time", e.at.clone()).prop("chatPart", part).prop("continued", continued);
            // Copy on hover; on the latest reply always
            let m = m.prop("actions", serde_json::json!([{"act": "copy"}]));
            let m = if latest { m.prop("reveal", "always") } else { m };
            // the person's own messages need no face
            if continued || e.kind == Kind::Mine { m } else { m.avatar(ui::avatar(e.who.clone()).seed(e.who.clone()).size(ui::AvatarSize::Sm)) }
        };
        let message = |side: &str, part: &str| -> Node<Msg> { head(ui::message(), part).prop("side", side).child(ui::md(e.text.clone()).key("t")).into() };
        match e.kind {
            // its references set off as code, as they stood out in the composer
            Kind::Mine => head(ui::message(), "prompt").prop("side", "end").child(ui::md(super::refs::marked(&e.text)).key("t")).into(),
            Kind::Thinking => self.thoughts(&[i]),
            Kind::Post { to_me } => {
                // the post's kind goes by the time, quiet: "21:25 · finding"
                let m: Node<Msg> = match e.text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
                    Some((kind, body)) => {
                        let m = head(ui::message(), "reply")
                            .prop("side", "start")
                            .prop("time", format!("{} · {kind}", e.at))
                            .child(ui::md(body.to_owned()).key("t"));
                        // a plan, line by line to note and answer; from the
                        // notice that it waits for the person too
                        let plan = if kind == "plan" && e.post > 0 { Some(i) } else { self.approval_plan(e) };
                        if let Some(j) = plan { m.child(self.plan_buttons(j)).into() } else { m.into() }
                    }
                    None => message("start", "reply"),
                };
                // a bar down a post to the person, as the ratatui screen has (collab's sheet)
                let m = if to_me { m.prop("role", FOR_ME) } else { m };
                if to_me && self.unread.contains(&i) { m.prop("status", "for you") } else { m }
            }
            // closing words that repeat the member's post: one line, opened by a click
            // a short head that never wraps against the frame; the words
            // themselves in the padded body, their first lines showing
            Kind::Text if e.fold => head(ui::message(), "reply")
                .prop("side", "start")
                .child(
                    ui::card()
                        .key("fold")
                        .head("after its post")
                        .prop("collapsible", true)
                        .prop("collapsed", true)
                        .prop("preview", serde_json::json!({ "lines": 2 }))
                        .child(ui::md(e.text.clone()).key("t")),
                )
                .into(),
            Kind::Text => message("start", "reply"),
            Kind::Tool(_) if e.run > 0 && self.filter == Filter::All => self.run_trace(i),
            Kind::Tool(state) => {
                let status = tool_status(state);
                // a failure's last lines show in its body: its head does not
                // say the error again
                let out = if self.carries(i) { output(&e.detail) } else { "" };
                let tail = state == ToolState::Failed && e.diff.is_empty() && !out.is_empty();
                let mut t = timed(tool_card(&e.who, &e.text, status, e.run, !tail).key(i), e.since, e.took).on_toggle(move |c| Msg::Unfold(i, !c));
                // a search's head says what it found: "5 matches in 4 files"
                if let Some(m) = &e.matches {
                    t = t.prop("note", m.summary());
                }
                // a member's plan, open as a checklist: its items, not its output
                if let Some((note, list)) = todo_view(e) {
                    return t.prop("note", note).child(list);
                }
                // a subagent's head: its type, what it does while it runs,
                // the first line of its report once done
                if let Some((kind, doing)) = &e.sub {
                    if !kind.is_empty() {
                        t = t.prop("meta", [format!("@{}", e.who), kind.clone()]);
                    }
                    let note = match state {
                        ToolState::Running => doing.as_str(),
                        _ => output(&e.detail).lines().find(|l| !l.trim().is_empty()).unwrap_or_default(),
                    };
                    if !note.is_empty() {
                        t = t.prop("note", note);
                    }
                    // what it did, call by call, in its sheet
                    // (none for one kept from before a restart: its steps were not)
                    let steps = if e.call.is_empty() { 0 } else { self.entries.iter().filter(|s| s.under == e.call).count() };
                    if steps > 0 {
                        // first in its body, over the report (tern sends no
                        // action for a hover button of a tool's head)
                        let label = if steps == 1 { "1 step".to_owned() } else { format!("{steps} steps") };
                        t = t.child(ui::button(label).key("steps").size(ui::ButtonSize::Sm).on_click(Msg::Open(format!("{}/{}", e.who, e.call))));
                    }
                }
                if !e.diff.is_empty() {
                    // numbered lines in the file's colors
                    let path = tool_line(&e.text).target;
                    // the head names the line the change starts at: "lib.rs:5"
                    if let Some((Mark::At, at)) = e.diff.first()
                        && let Some(n) = at.strip_prefix("@@ line ")
                    {
                        t = t.prop("target", format!("{path}:{n}"));
                    }
                    t = t.child(ui::diff().hunks(diff_hunks(&e.diff)).path(path.to_owned()).key("diff"));
                    // a long one shows its start, and "N more lines" opens it
                    if e.diff.len() > EDIT_LINES + 2 {
                        t = t.prop("collapsible", true).prop("collapsed", true).prop("preview", serde_json::json!({ "lines": EDIT_LINES }));
                    }
                } else {
                    // folded even with nothing in it yet: tern cuts a folded
                    // head's command to one line, so its icon, who and time
                    // stay on that line
                    t = t.prop("collapsible", true).prop("collapsed", true);
                }
                // only a card that carries its output: every frame reads it
                if self.carries(i)
                    && let Some(cmd) = command_node(e)
                {
                    t = t.child(cmd);
                }
                if e.diff.is_empty() && !out.is_empty() {
                    t = t.child(output_node(e, out, "out".into()));
                    // a failed test, CI run or build shows what failed, any
                    // other failure its last lines
                    if state == ToolState::Failed && (e.tests.is_some() || e.ci.is_some() || e.diags.is_some()) {
                        t = t.prop("collapsed", false);
                    } else if state == ToolState::Failed {
                        t = t.prop("preview", serde_json::json!({ "tail": 3 }));
                    }
                }
                t
            }
            Kind::Ask(state) => {
                let status = match state {
                    AskState::Pending => "ask",
                    AskState::Allowed => "done",
                    AskState::Denied => "error",
                    AskState::Withdrawn => "cancelled",
                };
                tool_card(&e.who, &e.text, status, 0, true).key(i)
            }
            Kind::Notice => match loud(e) {
                Some(tone) => {
                    let shot = shot_of(e).and_then(|p| Some((p, self.shots.get(p)?.as_ref()?)));
                    self.with_review(e, self.with_metrics(e, loud_card(e, tone, shot))).key(i).into()
                }
                None => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(i).prop("chatPart", "notice").into(),
            },
            // a member's context compacted, or collab started again after the
            // posts from before: a labeled rule across the stream, where what
            // came before ends
            Kind::Info if e.topic == "compacted" || e.topic == "restarted" => {
                ui::rule().key(i).label(e.text.clone()).time(e.at.clone()).prop("chatPart", "notice").into()
            }
            // a turn's receipt, as omp's for a finished agent: its name and
            // verb, the numbers, the files it changed; Show opens its closer look
            Kind::Info if e.topic.starts_with("receipt") => {
                let (verb, status) = match e.topic.strip_prefix("receipt ") {
                    Some("stopped") => ("stopped", "stopped"),
                    Some("failed") => ("failed", "failed"),
                    _ => ("finished", "done"),
                };
                let (numbers, changed) = e.detail.split_once('\n').unwrap_or((&e.detail, ""));
                let head = ui::row()
                    .key("head")
                    .role("omp.fleet.receipt.head")
                    .child(ui::text(format!("@{}", e.who)).key("name").role("omp.fleet.receipt.name"))
                    .child(ui::text(verb).key("verb").role("omp.fleet.receipt.verb"))
                    .child(ui::text(numbers.to_owned()).key("meta").role("omp.fleet.receipt.meta"));
                ui::col()
                    .key(i)
                    .role("omp.fleet.receipt")
                    .prop("ref", e.who.clone())
                    .prop("status", status)
                    .prop("chatPart", "notice")
                    .child(head)
                    .child(ui::text(changed.to_owned()).key("line").role("omp.fleet.receipt.line"))
                    .child(ui::row().key("acts").role("omp.fleet.receipt.acts").child(ui::button("Show").key("show").on_click(Msg::Peek(e.who.clone()))))
                    .into()
            }
            // collab's own release, as omp's notice of its own: an icon, the
            // head in bold, then the rest; a new release's notes under it
            Kind::Info if e.topic == "update" || e.topic == "news" => {
                let (head, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let mut line = vec![ui::span(head.to_owned()).style(ui::Token::Strong)];
                if !rest.is_empty() {
                    line.push(ui::span(format!(" · {rest}")));
                }
                let mut body = ui::col().key("body").prop("grow", 1).child(ui::text(line).key("head"));
                if !e.detail.is_empty() {
                    body = body.child(ui::md(e.detail.clone()).key("notes"));
                }
                let icon = if e.topic == "update" { "download" } else { "sparkle" };
                ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", "info")
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon(icon).key("icon"))
                    .child(body)
                    .into()
            }
            // the account's usage limit past its warning: a gauge, the head
            // in bold, when it resets, and a bar of its share; red once
            // reached
            Kind::Info if e.topic == "limit" => {
                let (head, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let (used, status) = e.detail.split_once(' ').unwrap_or((&e.detail, ""));
                let used: f64 = used.parse().unwrap_or(0.0);
                let line = vec![ui::span(head.to_owned()).style(ui::Token::Strong), ui::span(format!(" · {rest}")).style(ui::Token::Dim)];
                let bar = ui::meter()
                    .key("bar")
                    .value(used)
                    .thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) })
                    .style(ui::MeterStyle::Bar)
                    .size(ui::Size::Sm)
                    .label(format!("{:.0}%", used * 100.0))
                    .prop("max", serde_json::json!({"w": "48ch"}));
                let body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Sm).child(ui::text(line).key("head")).child(bar);
                ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", if status == "rejected" { "error" } else { "warning" })
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon("gauge").key("icon"))
                    .child(body)
                    .into()
            }
            // a member's turn that failed on its own: why, in red, and Retry,
            // which tells it to go on; once retried, the button is gone
            Kind::Info if e.topic == "failed" || e.topic == "retried" => {
                let mut head =
                    vec![ui::span(format!("@{}'s turn failed", e.who)).style(ui::Token::Error), ui::span(format!(" · {}", e.detail)).style(ui::Token::Dim)];
                // when collab tries again on its own
                if let Some((_, at)) = e.text.split_once("; collab retries at ").filter(|_| e.topic == "failed") {
                    head.push(ui::span(format!(" · retries at {at}")).style(ui::Token::Accent));
                }
                let mut row = ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", "error")
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon("x-circle").key("icon"))
                    .child(ui::text(head).key("head").prop("grow", 1));
                row = match e.topic.as_str() {
                    "failed" => row.child(ui::button("Retry").key("retry").on_click(Msg::Retry(i))),
                    _ => row.child(ui::text(ui::span("retried").style(ui::Token::Dim)).key("retried")),
                };
                row.into()
            }
            // the color is the span's: tern draws no text's tone in the stream;
            // collab's word dim as its quiet notices, its errors red
            Kind::Info => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(i).prop("chatPart", "notice").into(),
            Kind::Error => ui::text(ui::span(e.text.clone()).style(ui::Token::Error)).key(i).prop("chatPart", "notice").into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    #[test]
    fn what_is_typed_is_completed_from_what_was_sent() {
        let mut app = app();
        app.tern = true;
        app.sent = vec!["run the tests again".into(), "review task 9".into(), "run the shots".into()];
        let ghost = |app: &App| {
            let view = app.view();
            let all: String = view.regions().iter().flatten().map(|n| n.to_json().to_string()).collect();
            all.split(r#""ghost":""#).nth(1).map(|g| g[..g.find('"').unwrap()].to_owned())
        };
        // the newest that starts with what is typed
        app.input.set("run the ".into());
        assert_eq!(ghost(&app).as_deref(), Some("shots"));
        app.key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input.text(), "run the shots");
        // written whole, or matching none: no ghost
        assert_eq!(ghost(&app), None);
        app.input.set("deploy".into());
        assert_eq!(ghost(&app), None);
        // → at the end takes it too; not with the caret before the end
        app.input.set("review".into());
        app.input.left();
        assert_eq!(ghost(&app), None);
        app.input.end();
        app.key(KeyEvent::from(KeyCode::Right));
        assert_eq!(app.input.text(), "review task 9");
        // an @ list open completes the name, not the history
        app.sent.push("@alice look".into());
        app.input.set("@al".into());
        assert_eq!(ghost(&app), None);
        // a long paste sent before: its first line's rest, cut, not all of
        // it; Tab takes it whole
        let article = format!("article {}\n{}", "word ".repeat(30), "more lines\n".repeat(20));
        app.sent.push(article.clone());
        app.input.set("art".into());
        assert_eq!(ghost(&app), Some(format!("{}…", &article[3..63])));
        app.key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input.text(), article);
    }

    #[test]
    fn copy_offers_a_message_and_the_blocks_links_and_shas_in_it() {
        let text = "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test -q\ncargo clippy\n```\nAgain 22786fe; not a sha: deadbeef, 1234567";
        assert_eq!(
            copy_pieces(text),
            [
                ("commit", "22786fe".to_owned()),
                ("link", "https://github.com/stoolap/collab/pull/12".to_owned()),
                ("code", "cargo test -q\ncargo clippy".to_owned())
            ]
        );
        // base64 in OSC 52, padded
        assert_eq!(osc52("hello"), "\x1b]52;c;aGVsbG8=\x1b\\");
        assert_eq!((osc52("ab"), osc52("abc")), ("\x1b]52;c;YWI=\x1b\\".to_owned(), "\x1b]52;c;YWJj\x1b\\".to_owned()));
        let mut app = app();
        app.tern = true;
        app.submit("/copy");
        assert!(app.panel == Some((Panel::Copy, 0)));
        app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
        let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
        app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
        let rows = app.copy_rows();
        // newest first: the command whole, then the post without its kind and what is in it
        assert_eq!((rows[0].1, rows[0].2.as_str(), rows[0].3.as_str()), ("terminal", "$ cd x &&", "cd x &&\ncargo test"));
        assert_eq!((rows[1].1, rows[1].2.as_str()), ("message", "@bob: Merged at 22786fe, see https://github.com/stoolap/collab/pull/12."));
        assert!(rows[1].3.starts_with("Merged at"));
        assert_eq!(rows[2..].iter().map(|r| (r.0.as_str(), r.1)).collect::<Vec<_>>(), [("0.0", "commit"), ("0.1", "link"), ("0.2", "code")]);
        // the picker lists them, the first picked and shown whole
        let picker = app.copy_picker().to_json().to_string();
        assert!(picker.contains("cargo test") && picker.contains("\"copy\""), "{picker}");
        // tern copies a click on the preview itself, with no OSC 52
        let preview = app.copy_picker().to_json()["c"][0].clone();
        assert_eq!((preview["k"].as_str(), preview["p"]["actions"].clone()), (Some("code"), serde_json::json!({"click": "copy", "dblclick": "copy"})));
    }

    #[test]
    fn the_context_picker_says_a_member_in_a_turn_answers_after_it() {
        let mut app = app();
        app.tern = true;
        app.agents[0].status = Status::Working;
        (app.agents[0].context, app.agents[0].window) = (40_000, 1_000_000);
        app.submit("/context");
        let picker = app.context_picker().to_json().to_string();
        assert!(picker.contains("40K of 1000K tokens; its table by category comes once @alice's turn ends") && picker.contains("\"asked\""), "{picker}");
        // its close is an X, as every picker's (semih #4341, #4792)
        assert!(picker.contains(r#""role":"collab.context""#) && SHEET.contains("\n.pk-esc::before { content: '×';"), "{picker}");
        // and no bare count stands beside it, only Branch's "N rows" (semih #4801)
        assert!(
            SHEET.contains("\n.pk-count { display: none;")
                && SHEET.contains("\n[data-role='collab.branch'] .pk-count { display: inline;")
                && SHEET.contains("\n.pk-esc { margin-left: auto; }")
        );
        // a saved table shows at once, its messages at the count now
        let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
        let u = crate::tui::Usage {
            model: "m".into(),
            used: 30_000,
            window: 1_000_000,
            rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        };
        app.usages.insert("alice".into(), u);
        let picker = app.context_picker().to_json().to_string();
        assert!(!picker.contains("its table by category") && picker.contains("40k of 1m") && picker.contains("20k · 2%"), "{picker}");
    }

    #[test]
    fn a_saved_context_table_is_brought_to_the_count_now() {
        let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
        let u = crate::tui::Usage {
            model: "m".into(),
            used: 30_000,
            window: 1_000_000,
            rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        };
        let now = super::super::live(&u, 45_000);
        assert_eq!(now.used, 45_000);
        assert_eq!(now.rows, [row("System prompt", 20_000, 2.0), row("Messages", 25_000, 2.5), row("Free space", 955_000, 95.5)]);
        // no count yet: the table as it was
        assert_eq!(super::super::live(&u, 0), u);
    }

    /// What one screen update costs with a full stream: the view built,
    /// diffed with the last one and written as tern gets it, once per
    /// streamed token. Run alone:
    /// cargo test --release view_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn view_cost() {
        use crate::agents::AgentEvent;
        use tern_sdk::reconcile::Doc;
        let mut app = app();
        let edit = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a\nb\nc", "new_string": "a\nB\nc\nd" });
        for t in 0..40 {
            app.entry("collab", None, Kind::Notice, format!("@bob approved task {t} by @alice (lexer): ok"), String::new());
            app.agents[0].since = Some(Instant::now());
            app.agent_event(0, AgentEvent::Thinking("Let me look at the lexer first, then the tests.".into()));
            for c in 0..4 {
                let id = format!("{t}.{c}");
                app.agent_event(
                    0,
                    AgentEvent::ToolUse {
                        id: id.clone(),
                        name: "Bash".into(),
                        input: serde_json::json!({ "command": format!("grep -n token src/lexer.rs | head -{c}") }),
                    },
                );
                app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "120: let token = next();\n121: match token {".into() });
            }
            app.agent_event(0, AgentEvent::ToolUse { id: format!("{t}.e"), name: "Edit".into(), input: edit.clone() });
            app.agent_event(0, AgentEvent::ToolResult { id: format!("{t}.e"), is_error: false, text: "ok".into() });
            app.agent_event(0, AgentEvent::Text("Fixed: the lexer now stops at EOF. Tests pass.".into()));
            app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.01, window: 200_000, error: String::new() });
        }
        app.agents[0].since = Some(Instant::now());
        let mut last = Doc::from_view(app.view()).unwrap();
        let (n, mut ops_bytes) = (200u32, 0usize);
        let allocs = crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
        let mut parts = [std::time::Duration::ZERO; 3];
        let start = Instant::now();
        for i in 0..n {
            app.agent_event(0, AgentEvent::Delta(format!("word{i} ")));
            let t = Instant::now();
            let view = app.view();
            parts[0] += t.elapsed();
            let t = Instant::now();
            let next = Doc::from_view(view).unwrap();
            parts[1] += t.elapsed();
            let t = Instant::now();
            ops_bytes += serde_json::to_string(&last.ops(&next, "s")).unwrap().len();
            parts[2] += t.elapsed();
            last = next;
        }
        let took = start.elapsed() / n;
        let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) / u64::from(n);
        println!("{} entries: {took:?}, {allocs} allocations and {} bytes sent per streamed token", app.entries.len(), ops_bytes / n as usize);
        println!("view {:?}, tree {:?}, diff {:?}", parts[0] / n, parts[1] / n, parts[2] / n);
    }

    #[test]
    fn what_members_think_comes_next_are_chips_over_the_composer() {
        use crate::agents::AgentEvent;
        let chips = |app: &App| {
            let dock = app.view().regions()[1].unwrap().to_json();
            let next = dock["c"].as_array().unwrap().iter().find(|n| n["k"] == "suggestions").cloned();
            next.map(|n| n["p"]["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>())
        };
        let mut app = app();
        app.spawn("bob");
        assert_eq!(chips(&app), None);
        app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
        app.agent_event(1, AgentEvent::Suggestion("run the tests again".into()));
        // the newest first, one a member
        let first = format!("@{} look at the lexer", app.agents[0].name);
        assert_eq!(chips(&app).unwrap(), ["@bob run the tests again".to_owned(), first]);
        // not while something is written
        app.input.set("hi".into());
        assert_eq!(chips(&app), None);
    }

    #[test]
    fn a_todo_list_shows_as_a_checklist() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let todos = serde_json::json!({ "todos": [
            { "content": "Read the code", "activeForm": "Reading the code", "status": "completed" },
            { "content": "Run the tests", "activeForm": "Running the tests", "status": "in_progress" },
            { "content": "Commit", "activeForm": "Committing", "status": "pending" },
        ]});
        app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
        app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "TodoWrite".into(), input: todos });
        app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "Todos have been modified successfully".into() });
        let n = app.entries.len() - 1;
        // out of the run: the call before stays, the plan is not hidden by the next
        app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
        assert!(!app.entries[n].hidden && app.entries[n].run == 0);
        let c = app.node(n, false, false).to_json();
        assert_eq!((&c["p"]["target"], &c["p"]["note"]), (&serde_json::json!("Running the tests"), &serde_json::json!("1/3 done")));
        let list = c["c"].as_array().unwrap().iter().find(|k| k["k"] == "checklist").unwrap();
        let status: Vec<_> = list["p"]["phases"][0]["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
        assert_eq!(status, ["done", "active", "pending"]);
        // its result's words are not shown
        assert!(!c.to_string().contains("modified successfully"));
        // the plan written again: the latest shows, the earlier one hides
        let again = serde_json::json!({ "todos": [{ "content": "Commit", "activeForm": "Committing", "status": "in_progress" }] });
        app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "TodoWrite".into(), input: again });
        let last = app.entries.len() - 1;
        assert!(app.entries[n].hidden && !app.entries[last].hidden);
        // the member's tray card says where it is in it
        assert_eq!(app.agents[0].plan.as_deref(), Some("0/1 · Committing"));
        app.agents[0].status = Status::Working;
        assert!(super::cards::tray_card(&app.agents[0], "").to_json().to_string().contains("0/1 · Committing"));
        // idle, its plan left open says nothing: it is not at work on it
        app.agents[0].status = Status::Idle;
        assert!(!super::cards::tray_card(&app.agents[0], "").to_json().to_string().contains("Committing"));
        // another member's plan leaves this one's be
        let theirs = serde_json::json!({ "todos": [{ "content": "Review", "activeForm": "Reviewing", "status": "in_progress" }] });
        app.spawn("bob");
        app.agent_event(1, AgentEvent::ToolUse { id: "5".into(), name: "TodoWrite".into(), input: theirs });
        assert!(!app.entries[last].hidden);
    }

    #[test]
    fn a_turn_ends_with_a_receipt() {
        use crate::agents::AgentEvent;
        let mut app = app();
        // a turn without a tool call leaves none
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert!(!app.entries.iter().any(|e| e.topic.starts_with("receipt")));
        app.agents[0].since = Some(Instant::now());
        let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
        app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input: input.clone() });
        app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
        app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        let e = app.entries.last().unwrap();
        assert_eq!(e.topic, "receipt");
        assert!(e.text.starts_with("@alice finished · ") && e.text.ends_with(" · 3 tool calls · changed tui.rs"), "{}", e.text);
        // in tern, omp's receipt: name, verb, the numbers, the file, Show
        let n = app.entries.len() - 1;
        let r = app.node(n, false, false).to_json();
        assert_eq!(
            (&r["p"]["role"], &r["p"]["ref"], &r["p"]["status"]),
            (&serde_json::json!("omp.fleet.receipt"), &serde_json::json!("alice"), &serde_json::json!("done"))
        );
        let s = r.to_string();
        for want in [r#""text":"@alice""#, r#""text":"finished""#, "3 tool calls", r#""text":"changed tui.rs""#, r#""text":"Show""#] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // a turn ended on an error: failed, in red; one the person stopped: stopped
        let ended = |app: &mut App, stopped: bool, error: &str| {
            app.agents[0].since = Some(Instant::now());
            app.agents[0].stopped = stopped;
            app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
            app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: error.into() });
            let n = app.entries.iter().rposition(|e| e.topic.starts_with("receipt")).unwrap();
            let r = app.node(n, false, false).to_json();
            (app.entries[n].text.split(" · ").next().unwrap().to_owned(), r["p"]["status"].as_str().unwrap().to_owned())
        };
        assert_eq!(ended(&mut app, false, "API Error: 529 Overloaded"), ("@alice failed".into(), "failed".into()));
        assert_eq!(ended(&mut app, true, "Interrupted"), ("@alice stopped".into(), "stopped".into()));
    }

    #[test]
    fn help_opens_the_keys_panel() {
        let mut app = app();
        app.tern = true;
        // past the welcome, which has no Keys seg
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        // a seg in the bar opens it too
        let bar = app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
        assert!(bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys" && s["p"]["text"] == "Help" && s["p"]["icon"] == "keyboard"));
        // beside the composer only in a wide pane; a narrow one keeps its row
        assert!(bar["p"].get("role").is_none());
        app.wide = true;
        let bar = app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
        assert_eq!(bar["p"]["role"], "collab.beside");
        // the bar's segs sized for its 14px, so a hover has room
        assert!(SHEET.contains(".sf-status[data-id='dock.bar'] .sf-seg { height: 28px; padding: 0 10px;"));
        // a word with no space ("open_branch/pick_branch_row/…") breaks in
        // its box, the task list's popup too, rather than run past it
        // (semih #5244); with no weight, any rule of the kit's wins
        assert!(SHEET.contains("\n:where(*) { overflow-wrap: break-word; }"));
        app.submit("/help");
        assert!(app.panel == Some((Panel::Keys, 0)));
        let view = app.view();
        let o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
        assert_eq!((&o["p"]["role"], &o["p"]["actions"]["outside"]), (&serde_json::json!("omp.overlay.hotkeys"), &serde_json::json!("close")));
        let groups = o["c"][0]["c"].as_array().unwrap();
        let heads: Vec<&str> = groups.iter().map(|g| g["p"]["head"].as_str().unwrap()).collect();
        // the commands in two halves side by side, under the keys (semih #5011)
        assert_eq!(heads, ["Writing", "Panels", "A member asks", "Rules", "Commands", ""]);
        let count = |g: &serde_json::Value| g["c"][0]["c"].as_array().unwrap().len();
        assert_eq!(count(&groups[4]) + count(&groups[5]), crate::tui::COMMANDS.len());
        assert!(count(&groups[4]) - count(&groups[5]) <= 1);
        // what a rule is, in plain words, and where the rules and the always allowed are, for the person to edit
        // as JSON strings, so Windows' backslashes are escaped as in r
        let rules = serde_json::Value::from(app.paths.data.join(crate::rules::FILE).display().to_string()).to_string();
        let allowed = serde_json::Value::from(app.paths.data.join(crate::agents::ALLOWED).display().to_string()).to_string();
        let r = groups[3].to_string();
        assert!(r.contains(&rules) && r.contains(&allowed) && r.contains("refuses a member's tool call") && r.contains("Bash | git stash pop"), "{r}");
        let s = o.to_string();
        assert!(s.contains(r#"{"t":"ctrl+t","s":"key"}"#) && s.contains("/restart"), "{s}");
        // Ctrl+D leaves, not Ctrl+C
        assert!(s.contains(r#"{"t":"ctrl+d","s":"key"}"#) && !s.contains("ctrl+c"), "{s}");
        // Esc closes it, as any panel
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn the_spend_seg_opens_what_the_group_spent() {
        let mut app = app();
        app.tern = true;
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let sheet = |app: &App| {
            let view = app.view();
            let o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
            assert_eq!((&o["p"]["head"], &o["p"]["actions"]["outside"]), (&serde_json::json!("Spend"), &serde_json::json!("close")));
            // a window in the middle, as the Branch picker: no side, large, dimmed behind
            assert_eq!((&o["p"]["side"], &o["p"]["size"], &o["p"]["modal"]), (&serde_json::Value::Null, &serde_json::json!("lg"), &serde_json::json!(true)));
            o
        };
        // nothing measured yet: the spend tile and the members, no means
        app.agents[0].on_turn_end(1.5, 0);
        (app.agents[0].context, app.agents[0].window) = (130_000, 1_000_000);
        app.panel = Some((Panel::Spend, 0));
        let o = sheet(&app);
        let tiles = o["c"][0]["c"].as_array().unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!((&tiles[0]["c"][1]["p"]["text"], &tiles[0]["p"]["role"]), (&serde_json::json!("$1.50"), &serde_json::json!("omp.usage.stat")));
        let members = o["c"][1].to_string();
        assert!(members.contains("@alice") && members.contains("$1.50") && members.contains("130K of 1000K tokens"), "{members}");
        // each merge's group cost and each task's cost: their means, and
        // the merges in task order as a line
        app.hub
            .write(|s| {
                s.add_metric(7, "collab", "group cost", 4.0, Some("$"), None, None)?;
                s.add_metric(8, "collab", "group cost", 2.0, Some("$"), None, None)?;
                s.add_metric(8, "collab", "cost", 1.0, Some("$"), None, None)?;
                // a cost never counted, $0, is no task's cost
                s.add_metric(9, "collab", "cost", 0.0, Some("$"), None, None)?;
                s.add_metric(9, "collab", "group cost", 0.0, Some("$"), None, None).map(drop)
            })
            .unwrap();
        let o = sheet(&app);
        let tiles = o["c"][0]["c"].as_array().unwrap();
        let said: Vec<_> = tiles.iter().map(|t| (t["c"][0]["p"]["text"].clone(), t["c"][1]["p"]["text"].clone(), t["c"][2]["p"]["text"].clone())).collect();
        assert_eq!(
            said,
            [
                (serde_json::json!("Spent"), serde_json::json!("$1.50"), serde_json::json!("in all")),
                (serde_json::json!("Merge"), serde_json::json!("$3.00"), serde_json::json!("mean of 2")),
                (serde_json::json!("Task"), serde_json::json!("$1.00"), serde_json::json!("mean of 1")),
            ]
        );
        let chart = o["c"][1].to_string();
        assert!(chart.contains("$4.00 → $2.00"), "{chart}");
        // each member's context at its turns' ends: a compaction is a drop,
        // the merge's threshold a mark
        app.agents[0].on_turn_end(1.5, 0);
        app.agents[0].context = 40_000;
        app.agents[0].on_turn_end(1.6, 0);
        let o = sheet(&app);
        let p = &o["c"][2]["p"];
        assert_eq!(p["series"], serde_json::json!([{"label": "@alice", "values": [130.0, 40.0]}]));
        assert_eq!(p["marks"][0]["value"], serde_json::json!(100.0));
        // who worked when: each member's tool calls per 10 minutes, a
        // quiet slot blank, the busiest cell the full shade
        for (at, kind) in
            [("14:03", Kind::Tool(ToolState::Ok)), ("14:09", Kind::Tool(ToolState::Ok)), ("14:17", Kind::Tool(ToolState::Ok)), ("14:25", Kind::Text)]
        {
            let ix = app.entry("alice", Some(0), kind, "Bash x".into(), String::new());
            app.entries[ix].at = at.into();
        }
        let o = sheet(&app);
        let map = o["c"].as_array().unwrap().iter().find(|c| c["p"]["kind"] == "heatmap").expect("the heatmap");
        let p = &map["p"];
        let names: Vec<_> = app.agents.iter().map(|a| serde_json::json!(format!("@{}", a.name))).collect();
        assert_eq!(p["rows"], serde_json::Value::Array(names));
        let alice: Vec<_> = p["cells"][0].as_array().unwrap().iter().rev().take(3).rev().cloned().collect();
        assert_eq!(alice, [serde_json::json!(1.0), serde_json::json!(0.5), serde_json::Value::Null]);
        let tips = p["tips"][0].to_string();
        assert!(tips.contains("@alice 14:00: 2 calls") && tips.contains("@alice 14:10: 1 call\""), "{tips}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_running_check_has_its_row_over_the_composer() {
        let app = App::offline(&["alice"]);
        let checks = |app: &App| {
            app.view().regions()[1]
                .unwrap()
                .child_nodes()
                .iter()
                .find(|n| n.props().get("role") == Some(&serde_json::json!("collab.checks")))
                .map(|n| n.to_json())
        };
        assert!(checks(&app).is_none());
        app.hub.check_start(4, "1a2b3c4");
        let s = checks(&app).unwrap().to_string();
        assert!(s.contains("omp.hud.progress") && s.contains("check · task 4") && s.contains("\"elapsed\""), "{s}");
        // gone once it ends
        assert!(app.hub.check_end(4, "1a2b3c4"));
        assert!(checks(&app).is_none());
    }

    #[test]
    fn the_persons_posts_a_member_has_not_got_wait_in_the_queue() {
        let mut app = App::offline(&["alice", "bob"]);
        let queue = |app: &App| {
            app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue"))).map(|n| n.to_json())
        };
        assert!(queue(&app).is_none());
        app.agents[0].status = Status::Working;
        app.agents[1].status = Status::Working;
        let post = |id: i64, author: &str, body: &str| crate::hub::Posted {
            id,
            author: author.into(),
            kind: "say".into(),
            body: body.into(),
            mentions: Vec::new(),
            about: Default::default(),
        };
        app.posted(post(7, "semih", "hello all\nsecond line"));
        // a member's post is no queue of the person's
        app.posted(crate::hub::Posted { mentions: vec!["alice".into()], ..post(8, "bob", "@alice look") });
        let q = queue(&app).expect("the queue");
        let items = q["c"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{q}");
        assert_eq!(
            (&items[0]["p"]["role"], &items[0]["c"][1]["p"]["text"], &items[0]["c"][2]["p"]["text"]),
            (&serde_json::json!("omp.queue.item"), &serde_json::json!("hello all"), &serde_json::json!("waits for @alice @bob"))
        );
        // Steer at the row's end cuts in, so it goes now, a
        // quiet icon, not a loud button
        let steer = &items[0]["c"][3]["p"];
        assert_eq!(
            (&steer["key"], &steer["icon"], &steer["variant"]),
            (&serde_json::json!("steer"), &serde_json::json!("send"), &serde_json::json!("quiet")),
            "{q}"
        );
        // once alice has read it in the group, mid-turn, it waits for bob
        // alone, though her queue still holds it till her turn ends
        let slot = app.hub.join("alice").expect("a slot");
        app.hub.set_seen(slot, 7);
        assert_eq!(app.hub.seen("alice"), 7);
        assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
        app.agents[0].queue.clear();
        assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
        app.agents[1].queue.clear();
        assert!(queue(&app).is_none());
        // "waits for" sits on the post's line, not above its middle
        assert!(SHEET.contains("[data-role='omp.queue.count'] { flex: none; position: relative; top: 3px; }"));
    }

    #[test]
    fn a_queued_post_cancelled_reaches_no_one_and_leaves_the_group() {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Working;
        let id = app.hub.post("semih", "say", "@alice wait, not that").unwrap();
        app.posted(crate::hub::Posted {
            id,
            author: "semih".into(),
            kind: "say".into(),
            body: "@alice wait, not that".into(),
            mentions: vec!["alice".into()],
            about: Default::default(),
        });
        app.held.push(("bob".into(), id, format!("[collab] #{id} @semih wrote to you:\n@alice wait, not that")));
        let q = app.view().regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue")))
            .map(|n| n.to_json())
            .expect("the queue");
        // the newest one no member has: "⌥ ↑ Edit" after Steer at the row's end
        assert_eq!(q["c"][0]["c"][4]["p"]["key"], "edit", "{q}");
        assert_eq!(q["c"][0]["c"][4]["c"][0]["p"]["keys"], serde_json::json!(["alt", "up"]), "{q}");
        // Alt+↑ takes it back, only into an empty composer
        let alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
        app.input.set("draft".into());
        assert!(!app.edit_queued(&alt_up));
        app.input.clear();
        assert!(app.edit_queued(&alt_up));
        assert!(app.agents[0].queue.is_empty() && app.held.is_empty());
        assert!(app.queued().is_empty());
        // the stream says so; the group has it no more; its text is back to mend
        let e = app.entries.iter().find(|e| e.post == id).unwrap();
        assert!(e.kind == Kind::Info && e.text == "taken back: @alice wait, not that", "{}", e.text);
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
        assert!(recent.iter().all(|r| r.id != id));
        assert_eq!(app.input.text(), "@alice wait, not that");
        // Edit's click with a draft written meanwhile: back over it, nothing lost
        let again = app.hub.post("semih", "say", "@alice once more").unwrap();
        app.posted(crate::hub::Posted {
            id: again,
            author: "semih".into(),
            kind: "say".into(),
            body: "@alice once more".into(),
            mentions: vec!["alice".into()],
            about: Default::default(),
        });
        app.input.set("a draft".into());
        app.unsend(again);
        assert_eq!(app.input.text(), "@alice once more\na draft");
        app.input.clear();
        // one an idle member got at once, or one a member read, has no
        // Cancel and stays
        let cancel = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains(r#""key":"edit""#);
        let to_all = app.hub.post("semih", "say", "both of you").unwrap();
        app.posted(crate::hub::Posted {
            id: to_all,
            author: "semih".into(),
            kind: "say".into(),
            body: "both of you".into(),
            mentions: Vec::new(),
            about: Default::default(),
        });
        assert_eq!(app.queued().len(), 1);
        assert!(!cancel(&app));
        app.unsend(to_all);
        assert_eq!(app.agents[0].queue.len(), 1);
        app.agents[0].queue.clear();
        let read = app.hub.post("semih", "say", "@alice and this").unwrap();
        app.posted(crate::hub::Posted {
            id: read,
            author: "semih".into(),
            kind: "say".into(),
            body: "@alice and this".into(),
            mentions: vec!["alice".into()],
            about: Default::default(),
        });
        assert!(cancel(&app));
        let slot = app.hub.join("alice").expect("a slot");
        app.hub.set_seen(slot, read);
        app.held.push(("bob".into(), read, format!("[collab] #{read} @semih wrote to you:\n@alice and this")));
        assert!(!cancel(&app));
    }

    #[test]
    fn a_tool_card_is_folded_so_a_long_command_is_one_line() {
        let mut app = app();
        // running, nothing in it yet: folded all the same
        let run = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cd /a; git show x | grep -n key; cargo test".into(), String::new());
        // an edit's diff stays open
        let edit = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
        app.entries[edit].diff = vec![(Mark::Del, "a".into()), (Mark::Add, "b".into())];
        let card = |i: usize| app.node(i, false, false).to_json();
        assert_eq!((&card(run)["p"]["collapsible"], &card(run)["p"]["collapsed"]), (&serde_json::json!(true), &serde_json::json!(true)));
        assert!(card(edit)["p"].get("collapsed").is_none());
    }

    #[test]
    fn an_edit_is_a_numbered_diff_and_a_long_one_folds() {
        let s = |m: Mark, l: &str| (m, l.to_owned());
        // two lines of context before line 5, the change, one after
        let d = vec![s(Mark::At, "@@ line 5"), s(Mark::Same, "a"), s(Mark::Same, "b"), s(Mark::Del, "c"), s(Mark::Add, "C"), s(Mark::Same, "d")];
        let h = diff_hunks(&d);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].old_start, h[0].new_start), (Some(3), Some(3)));
        assert_eq!(h[0].lines, [" a", " b", "-c", "+C", " d"]);
        // a MultiEdit's second hunk: on its new side past the 2 lines the first added
        let multi = vec![s(Mark::At, "@@ line 2"), s(Mark::Add, "x"), s(Mark::Add, "y"), s(Mark::At, "@@ line 9"), s(Mark::Del, "z")];
        let h = diff_hunks(&multi);
        assert_eq!(h.iter().map(|h| (h.old_start, h.new_start)).collect::<Vec<_>>(), [(Some(2), Some(2)), (Some(9), Some(11))]);
        // a change not found in its file: one hunk, unnumbered
        let h = diff_hunks(&[s(Mark::Add, "x")]);
        assert_eq!((h.len(), h[0].old_start, h[0].lines.clone()), (1, None, vec!["+x".to_owned()]));
        let mut app = app();
        let edit = app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
        app.entries[edit].diff = d;
        let c = app.node(edit, false, false).to_json();
        let diff = c["c"].as_array().unwrap().iter().find(|n| n["k"] == "diff").expect("a diff");
        assert_eq!((&diff["p"]["path"], &diff["p"]["hunks"][0]["oldStart"]), (&serde_json::json!("src/lib.rs"), &serde_json::json!(3)));
        // the head names the line the change starts at
        assert_eq!(c["p"]["target"], "src/lib.rs:5");
        // every card's head ends where its box ends: who, +N −M and the time
        // side by side there; its status in its icon's
        // place, fold and copy past the box's edge
        assert!(SHEET.contains(".sf-tool:not(.ask-card) > .sf-tool-head { position: relative; padding-right: 6px; }"));
        assert!(SHEET.contains(".sf-tool-head > .sf-tool-time.fast { display: none; }") && SHEET.contains(".sf-tool-head > .sf-tool-st { left: 6px; }"));
        assert!(c["p"].get("collapsed").is_none());
        // past EDIT_LINES it folds to them, "N more lines" under
        app.entries[edit].diff = (0..30).map(|n| s(Mark::Add, &n.to_string())).collect();
        let c = app.node(edit, false, false).to_json();
        assert_eq!((&c["p"]["collapsed"], &c["p"]["preview"]["lines"]), (&serde_json::json!(true), &serde_json::json!(EDIT_LINES)));
    }

    #[test]
    fn an_old_call_carries_its_output_once_opened() {
        let mut app = app();
        let call = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nCargo.toml".into());
        let has_out = |app: &App| app.node(call, false, false).to_json().to_string().contains("Cargo.toml");
        assert!(has_out(&app));
        // past the last WITH_OUTPUT entries the frame does not copy it
        for n in 0..WITH_OUTPUT {
            app.entry("bob", None, Kind::Text, n.to_string(), String::new());
        }
        assert!(!has_out(&app));
        // tern says it opened: it is there from then on
        let card = format!("{:?}", app.node(call, false, false));
        assert!(card.contains(r#"Event("toggle")"#), "{card}");
        app.opened.push(call);
        assert!(has_out(&app));
    }

    #[test]
    fn an_opened_run_that_grows_keeps_its_old_lines_output() {
        let mut app = app();
        let call = |app: &mut App, n: usize| {
            let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), format!("Bash ls {n}"), format!("{{}}\n\n── result ──\nout{n}."));
            app.entries[ix].run = n;
            ix
        };
        for n in 0..=WITH_OUTPUT {
            call(&mut app, n);
        }
        let last = app.entries.len() - 1;
        let has_first = |app: &App, i| app.node(i, false, false).to_json().to_string().contains("out0.");
        assert!(!has_first(&app, last));
        app.opened.push(last);
        assert!(has_first(&app, last));
        // a call more: the run is keyed by it, and its first line keeps its output
        let next = call(&mut app, WITH_OUTPUT + 1);
        assert!(has_first(&app, next));
    }

    #[test]
    fn the_ask_card_counts_the_asks_behind_it() {
        let mut app = app();
        let note = |app: &App| {
            let view = app.view();
            let dock = view.regions()[1].unwrap();
            dock.child_nodes().iter().find(|n| n.kind() == "tool").expect("the ask card").props()["note"].clone()
        };
        for (who, what) in [("alice", "Bash git push"), ("carol", "Bash rm -rf target")] {
            let ix = app.entry(who, None, Kind::Ask(AskState::Pending), what.into(), String::new());
            app.asks.push_back(ix);
        }
        assert_eq!(note(&app), "+1 more · Ctrl+Y allow · Ctrl+A always, every member · Ctrl+N deny");
        app.asks.pop_back();
        assert_eq!(note(&app), "Ctrl+Y allow · Ctrl+A always, every member · Ctrl+N deny");
    }

    #[test]
    fn a_message_for_the_person_stands_out() {
        let mut app = app();
        let post = |id: i64, to: &str, body: &str| crate::hub::Posted {
            id,
            author: "bob".into(),
            kind: "question".into(),
            body: body.into(),
            mentions: vec![to.into()],
            about: Default::default(),
        };
        app.posted(post(1, "semih", "@semih which way?\nthe second line"));
        app.posted(post(2, "carol", "@carol ok"));
        let view = app.view();
        let dock = view.regions()[1].unwrap();
        // a toast says who wrote, its first line under it
        let toast = dock.child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
        let p = toast.props();
        assert_eq!(
            (&p["text"], &p["sub"], &p["tone"]),
            (&serde_json::json!("@bob wrote to you"), &serde_json::json!("@semih which way?"), &serde_json::json!("info"))
        );
        // the message says it is for the person until read; the other does not
        let main = view.regions()[0].unwrap().to_json().to_string();
        assert_eq!(main.matches(r#""status":"for you""#).count(), 1, "{main}");
        // and it has collab's quiet accent bar, no yellow, the other not
        assert_eq!(main.matches(FOR_ME).count(), 1, "{main}");
        assert!(SHEET.contains(FOR_ME) && SHEET.contains("font-size: 14px") && SHEET.contains("border-left: 2px solid var(--sf-c-accent)"));
        // an earlier reply keeps no blank row for its hover actions
        assert!(SHEET.contains(".sf-message[data-side='start']:not(.reveal) > .sf-msg-foot { position: absolute;"));
        // the stream's text is tern's own 13px: 12 and 12.5 were too small
        assert!(!SHEET.contains(".sf-message, .sf-tool:not(.ask-card), .sf-card"));
        assert!(!SHEET.contains("var(--warn) r g b"));
        // the seg shows its tone on a bell, and a click goes to it; first
        // under the prompt, not in the status bar (semih #6100)
        let bar = dock.child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
        assert!(!bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "unread"), "{bar}");
        let bar = app.composer_bar().to_json();
        let seg = &bar["c"][0]["c"][0];
        assert_eq!((&bar["c"][0]["p"]["key"], &seg["p"]["key"]), (&serde_json::json!("extras"), &serde_json::json!("unread")), "{bar}");
        assert_eq!(seg["p"]["text"], format!("{ENVELOPE}messages · 1 new"));
        // its key is in its hover tip, not on the bar (semih #5014)
        assert_eq!(seg["p"]["title"], "My Messages  Ctrl+P");
        // a click on it opens the person's inbox: the posts to it, newest first
        app.posted(post(3, "semih", "@semih and this?"));
        app.panel = Some((Panel::Inbox, 0));
        let view = app.view();
        let sheet = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
        // a window in the middle at Branch's size, one for the list and a
        // post, not a sheet at a side
        assert_eq!(
            (&sheet["p"]["head"], sheet["p"].get("side"), &sheet["p"]["role"], &sheet["p"]["modal"]),
            (&serde_json::json!("My messages"), None, &serde_json::json!("collab.inbox"), &serde_json::json!(true))
        );
        assert!(SHEET.contains(".sf-overlay[data-role='collab.inbox'] > .sf-ov-card { width: 100%; max-width: 1120px; height: 100%; max-height: 760px; }"));
        // Ctrl+P closes it, and opens it again
        let ctrl_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        app.tern_key(ctrl_p);
        assert!(app.panel.is_none());
        app.tern_key(ctrl_p);
        assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        // an × at its head closes it
        assert!(sheet.to_string().contains(r#""icon":"x""#), "{sheet}");
        // a mail list: who and the kind, the first line, "new" while unread,
        // and a dot before its who in bold
        let posts = sheet["c"][0]["c"].as_array().unwrap();
        let rows: Vec<(&str, &str, bool, &str, &str)> = posts
            .iter()
            .map(|p| {
                let label = &p["p"]["label"];
                (
                    label[0]["t"].as_str().unwrap(),
                    label[1]["t"].as_str().unwrap(),
                    label[1]["s"] == "strong",
                    p["p"]["detail"].as_str().unwrap(),
                    p["p"]["value"][0]["t"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(rows, [("● ", "@bob · question", true, "and this?", "new"), ("● ", "@bob · question", true, "which way?", "new")]);
        let newest = app.entries.len() - 1;
        // sending a message in tern reads none of them: My messages does
        app.tern = true;
        app.input.set("@bob on it".into());
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.unread.len(), 2);
        app.panel = Some((Panel::Inbox, 0));
        // a click on one reads it whole in the sheet, read
        app.read(Some(newest));
        assert!(!app.unread.contains(&newest) && app.unread.len() == 1);
        let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
        let s = sheet.to_string();
        for want in [r#""text":"← Back""#, r#""text":"Show in stream""#, r#""author":"@bob""#, "question", "@semih and this?"] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // Back, Show in stream and the × in its head, at hand however long
        // the post: the head's end is its last child, the post its first
        let kids = sheet["c"].as_array().unwrap();
        let end = kids.last().unwrap().to_string();
        assert!(end.contains("← Back") && end.contains("Show in stream") && end.contains(r#""icon":"x""#), "{end}");
        assert!(!kids[0].to_string().contains("← Back"), "{}", kids[0]);
        let reply = &sheet["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "reply").expect("a reply")["p"];
        assert_eq!(reply["placeholder"], "Reply to @bob");
        // bob's next-message guess is a chip over the reply, without the name
        app.ghosts = vec!["@bob either way".into()];
        let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
        let chips = sheet["c"].as_array().unwrap().iter().find(|c| c["k"] == "suggestions").expect("a chip");
        assert_eq!((&chips["p"]["items"][0]["text"], &chips["p"]["items"][0]["id"]), (&serde_json::json!("either way"), &serde_json::json!("@bob either way")));
        app.ghosts.clear();
        // Back is the list again; Show in stream shows it there, the inbox closed
        app.read(None);
        assert!(app.view().regions()[2].unwrap().to_json().to_string().contains(r#""label":[{"t":"@bob · question","s":"muted"}]"#));
        app.goto(newest);
        assert!(app.panel.is_none());
        // with nothing unread the seg stays, quiet: the inbox is always a click away
        app.next_mention();
        assert_eq!(app.sel, Some(0));
        let view = app.view();
        assert!(!view.regions()[0].unwrap().to_json().to_string().contains("for you"));
        let bar = app.composer_bar().to_json();
        let seg = &bar["c"][0]["c"][0];
        assert_eq!((&seg["p"]["text"], seg["p"].get("tone")), (&serde_json::json!(format!("{ENVELOPE}messages")), None));
        // the reply under a post read whole takes the keys; sent, it names
        // the post and quotes it without waking anyone
        // a draft in the composer waits aside, not sent as the reply, and
        // the composer does not show the reply too
        app.panel = Some((Panel::Inbox, 0));
        app.input.set("half a draft".into());
        app.read(Some(newest));
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        for c in "yes, @carol".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(!dock.contains("yes, @carol") && !dock.contains("half a draft"), "{dock}");
        // nor whom it goes to: the reply goes to the post's writer
        assert!(!dock.contains(r#""key":"to""#), "{dock}");
        app.key(KeyEvent::from(KeyCode::Enter));
        let sent: Vec<String> = rx.try_iter().map(|p| p.body).collect();
        assert_eq!(sent, ["@bob re #3 (\"and this?\"): yes, @carol"]);
        // sent, the conversation stays open: the reply joins it, and so
        // does bob's answer to that, read as it comes; the draft still aside
        assert!(app.reading == Some(newest) && app.input.is_empty());
        app.posted(crate::hub::Posted { author: "semih".into(), kind: "say".into(), ..post(4, "bob", &sent[0]) });
        app.posted(post(5, "semih", "@semih re #4 carol agrees"));
        assert_eq!(app.thread(newest), [newest, newest + 1, newest + 2]);
        assert!(!app.unread.contains(&(newest + 2)));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        for want in ["@semih and this?", r#""author":"you","side":"end""#, r#""text":"yes, @carol""#, "carol agrees"] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // the reply without its head: the conversation says what it answers
        assert!(!s.contains("re #3 (") && s.contains(r#""text":"carol agrees""#), "{s}");
        // the next reply answers bob's newest
        assert_eq!(app.replying().map(|e| e.post), Some(5));
        // the list: a row a conversation, its newest post and how many
        app.read(None);
        assert_eq!(app.input.text(), "half a draft");
        let s = app.view().regions()[2].unwrap().to_json().to_string();
        assert!(s.contains("@bob · question · 3 messages") && s.contains("carol agrees") && !s.contains("and this?"), "{s}");
        // "re #N" and re://N name what a post answers, as a word of its own
        assert_eq!([text::answers("ok, re #12 and re #3"), text::answers("x (re://7)"), text::answers("more #5")], [Some(12), Some(7), None]);
        // a reply's head, of one name, goes in a conversation; the quote's
        // end is the last `"): ` within its reach, a reply's own stays
        let long = format!("@bob re #3 (\"{}…\"): {}f(\"x\"): ok", "q".repeat(60), "w".repeat(10));
        let heads =
            ["@semih re #4547: yes", "@bob re #3 (\"a \"): b\"): yes", "@semih re #4 yes", "@semih @bob re #4: yes", "@semih yes", "@semih re #x: yes", &long];
        let want = ["yes", "yes", "yes", "@semih @bob re #4: yes", "@semih yes", "@semih re #x: yes", &format!("{}f(\"x\"): ok", "w".repeat(10))];
        assert_eq!(heads.map(text::unheaded), want);
        // a post left unanswered gives the draft back too
        app.read(Some(newest));
        app.key(KeyEvent::from(KeyCode::Char('x')));
        // Esc in it goes back to the list, as ← Back does (semih #4841)
        app.tern_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.reading.is_none() && app.panel == Some((Panel::Inbox, 0)));
        assert_eq!(app.input.text(), "half a draft");
        // Esc on the list closes it
        app.tern_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_members_thoughts_are_lines_on_a_rail_its_calls_one_run() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
        app.agent_event(0, AgentEvent::Thinking("Checking the guard.\n\nIt holds the stripe.".into()));
        app.agent_event(0, call("1", "ls"));
        app.agent_event(0, AgentEvent::Thinking("Now the marker.".into()));
        app.agent_event(0, call("2", "git status"));
        app.entry("bob", Some(1), Kind::Thinking, "bob's own.".into(), String::new());
        let main = app.view().regions()[0].unwrap().to_json();
        let nodes = main["c"].as_array().unwrap();
        // a thought leaves the run whole: one rail, then one run of two calls
        let kinds: Vec<(&str, &serde_json::Value)> = nodes.iter().map(|n| (n["k"].as_str().unwrap(), &n["p"]["variant"])).collect();
        assert_eq!(kinds, [("trace", &serde_json::json!("rail")), ("trace", &serde_json::json!("summary")), ("trace", &serde_json::json!("rail"))]);
        let rail = &nodes[0];
        assert_eq!(rail["p"]["role"], "collab.thoughts");
        let lines: Vec<&str> = rail["p"]["lines"].as_array().unwrap().iter().map(|l| l["title"].as_str().unwrap()).collect();
        assert_eq!(lines, ["@alice · Checking the guard.", "Now the marker."]);
        // a line opens to the whole thought
        assert_eq!(rail["c"][0]["p"]["text"], "Checking the guard.\n\nIt holds the stripe.");
        // another member's thought is its own rail, after who
        assert_eq!(nodes[2]["p"]["lines"][0]["title"], "@bob · bob's own.");
        assert!(SHEET.contains(".sf-trace[data-role='collab.thoughts'] .sf-trace-row .sf-trace-title { font-style: italic; }"));
        // lines in a row sit 8px apart, not the stream's 20
        assert!(SHEET.contains(".sf-trace + .sf-trace { margin-top: -12px; }"));
        // a run's lines keep their times on one edge, the chevron over it
        assert!(SHEET.contains(".sf-trace-line > .sf-trace-row > .sf-chev { position: absolute;"));
    }

    #[test]
    fn a_failed_turn_offers_retry_once() {
        use crate::agents::{AgentEvent, Status};
        let mut app = app();
        let failed = |app: &mut App| {
            app.agents[0].status = Status::Working;
            app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: "API Error: 529 Overloaded".into() });
        };
        failed(&mut app);
        let ix = app.entries.iter().rposition(|e| e.topic == "failed").expect("the failed card");
        let card = app.node(ix, false, false).to_json().to_string();
        assert!(card.contains("@alice's turn failed") && card.contains("API Error: 529 Overloaded") && card.contains("\"Retry\""), "{card}");
        // Retry tells it to go on (here queued: it works again), once
        app.agents[0].status = Status::Working;
        app.retry(ix);
        app.retry(ix);
        assert_eq!(app.agents[0].queue.len(), 1);
        assert!(app.agents[0].queue[0].1.contains("Your last turn failed (API Error: 529 Overloaded)"));
        let card = app.node(ix, false, false).to_json().to_string();
        assert!(!card.contains("\"Retry\"") && card.contains("retried"), "{card}");
        // its turn ends: the queued Retry goes, though the member read past 0
        // (sending fails here: no process)
        app.agents[0].status = Status::Idle;
        assert!(app.agents[0].flush(7, || None).is_err() && app.agents[0].queue.is_empty());
        // a turn the person stopped is no failure
        let before = app.entries.iter().filter(|e| e.topic == "failed").count();
        app.agents[0].stopped = true;
        failed(&mut app);
        assert_eq!(app.entries.iter().filter(|e| e.topic == "failed").count(), before);
        assert!(!app.agents[0].stopped);
        // a member taken out is not retried
        failed(&mut app);
        let ix = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
        app.agents[0].removed = true;
        app.retry(ix);
        assert_eq!(app.entries[ix].topic, "failed");
    }

    #[test]
    fn a_turn_failed_on_a_passing_error_is_retried_on_its_own() {
        use crate::agents::{AgentEvent, Status};
        let mut app = app();
        let (tx, _rx) = std::sync::mpsc::channel();
        app.tx = Some(tx);
        let failed = |app: &mut App, error: &str| {
            app.agents[0].status = Status::Working;
            app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: error.into() });
            app.entries.iter().rposition(|e| e.topic == "failed").unwrap()
        };
        let ix = failed(&mut app, "API Error: 529 Overloaded");
        let card = app.node(ix, false, false).to_json().to_string();
        assert!(card.contains(" · retries at ") && card.contains("\"Retry\""), "{card}");
        // its time comes: it is told to go on, as by Retry (queued: it works)
        app.agents[0].status = Status::Working;
        app.handle(super::super::Ev::Retry("alice".into(), 1));
        assert_eq!((app.entries[ix].topic.as_str(), app.agents[0].queue.len()), ("retried", 1));
        assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
        // it fails again: the next try; the first's time coming late does nothing
        let ix = failed(&mut app, "API Error: Connection lost mid-response.");
        app.handle(super::super::Ev::Retry("alice".into(), 1));
        assert_eq!(app.entries[ix].topic, "failed");
        // the person pressed Retry first: the timer sends nothing more
        app.agents[0].status = Status::Working;
        app.retry(ix);
        app.handle(super::super::Ev::Retry("alice".into(), 2));
        assert_eq!(app.agents[0].queue.len(), 1);
        // a turn that ends well starts the count again
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert!(!app.retries.contains_key("alice"));
        // a turn of its own (a wake) ended since a failure: no retry comes, so
        // the card offers none
        let ix = failed(&mut app, "API Error: 529 Overloaded");
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        let card = app.node(ix, false, false).to_json().to_string();
        assert!(!card.contains("retries at") && !card.contains("\"Retry\""), "{card}");
        // an error a retry would repeat is left to the person
        let ix = failed(&mut app, "API Error: 400 Prompt is too long");
        assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
        assert!(!app.retries.contains_key("alice"));
    }

    #[test]
    fn session_info_heads_the_member_sheet_and_a_failed_collab_server_is_said_once() {
        use crate::agents::{AgentEvent, Init};
        let mut app = app();
        let init = |collab: &str| {
            AgentEvent::Init(Init {
                model: "claude-opus-5-5".into(),
                version: "2.1.3".into(),
                mode: "acceptEdits".into(),
                servers: vec![("collab".into(), collab.into()), ("docs".into(), "needs-auth".into())],
            })
        };
        let errors = |app: &App| app.entries.iter().filter(|e| e.kind == Kind::Error).count();
        app.agent_event(0, init("connected"));
        assert_eq!(errors(&app), 0);
        app.open("alice");
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        for want in ["claude-opus-5-5 · v2.1.3 · acceptEdits", r#""collab""#, "docs needs-auth"] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // failed: said once, not again each turn it stays so
        app.agent_event(0, init("failed"));
        app.agent_event(0, init("failed"));
        assert_eq!(errors(&app), 1);
        assert!(app.entries.iter().any(|e| e.kind == Kind::Error && e.text.contains("@alice's collab MCP server failed")));
    }

    #[test]
    fn rewind_goes_back_to_before_a_message_with_a_note_and_the_read_then() {
        use crate::agents::{AgentEvent, Status};
        let mut app = app();
        app.tern = true;
        // its read: up to 5 when it was told "first", 7 when that went, 9 since
        app.hub.rewind_to("alice", 0);
        app.hub.set_seen(0, 5);
        app.agents[0].status = Status::Working;
        // before any reply of its own there is nothing to fork at
        app.tell(0, 0, "zero".into());
        app.agent_event(0, AgentEvent::Reply("u1".into()));
        // told mid-turn: it goes after the turn, so its point is the turn's
        // last reply, known at its end
        app.tell(0, 0, "first\nmore".into());
        app.agent_event(0, AgentEvent::Reply("u2".into()));
        // and its read then, what it read in the rest of the turn too
        app.hub.set_seen(0, 7);
        app.agents[0].queue.clear();
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        app.agents[0].status = Status::Working;
        app.hub.set_seen(0, 9);
        app.tell(0, 0, "[collab] #3 @semih wrote to you:\nsecond".into());
        app.agent_event(0, AgentEvent::Reply("u3".into()));
        assert_eq!(app.agents[0].turns.iter().map(|t| t.uuid.as_str()).collect::<Vec<_>>(), ["u2", ""]);
        // one still queued has no point yet
        app.submit("/rewind @alice 1");
        assert!(app.entries.last().unwrap().text.contains("queued for after its turn"));
        assert_eq!(app.agents[0].turns.len(), 2);
        // the picker lists them newest first
        app.submit("/rewind @alice");
        assert!(app.panel == Some((Panel::Rewind(0), 0)));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        // a wake by what was said, not its head
        let (second, first) = (s.find("· #3 @semih: second").expect("second"), s.find("· first").expect("first"));
        assert!(second < first, "{s}");
        // 2: before "first"; it is mid-turn, so the fork waits for its end
        app.submit("/rewind @alice 2");
        let a = &app.agents[0];
        assert_eq!((a.rewind_at.as_deref(), a.turns.len()), (Some("u2"), 0));
        let note = a.rewound.as_deref().unwrap();
        assert!(
            note.contains("just before this message of") && note.contains("\"first\"") && note.contains("You hold no task.") && note.contains("HEAD is"),
            "{note}"
        );
        assert_eq!(app.hub.seen("alice"), 7);
        assert!(app.entries.last().unwrap().text.contains("its files stay as they are"));
    }

    #[test]
    fn a_button_is_counted_by_its_name_and_typing_is_not() {
        assert_eq!(button(&Msg::Peek("alice".into())).as_deref(), Some("Peek"));
        // a button that does a command is counted as that command
        assert_eq!(button(&Msg::Spend).as_deref(), Some("$"));
        assert_eq!(button(&Msg::Resume).as_deref(), Some("/resume"));
        // Approve writes /review into the composer: counted as it is sent
        assert_eq!(button(&Msg::Review(3, "ok".into())), None);
        for typing in [Msg::Send("hi".into()), Msg::Edit(0, 0, "h".into(), 1, 0), Msg::Submit, Msg::Focus] {
            assert_eq!(button(&typing), None);
        }
    }

    #[test]
    fn the_spend_sheet_charts_the_days_once_a_turn_spent() {
        let mut app = app();
        app.panel = Some((Panel::Spend, 0));
        let sheet = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(!sheet(&app).contains("spent each day"));
        // a member's first turn counts none: its cost may be from before
        let end = |app: &mut App, cost: f64| {
            app.agent_event(0, crate::agents::AgentEvent::TurnEnd { is_error: false, cost, window: 0, error: String::new() });
        };
        end(&mut app, 1.0);
        // the days are read as a turn ends, not as the sheet is drawn
        app.hub.write(|s| s.add_turn("bob", 2.0, 0)).unwrap();
        app.hub.write(|s| s.add_turn("bob", 2.5, 0)).unwrap();
        assert!(!sheet(&app).contains("spent each day"));
        end(&mut app, 1.75);
        let s = sheet(&app);
        let today = chrono::Local::now().format("%b %-d").to_string();
        for want in ["spent each day, the last 14; today $1.25", &format!("{today}: $1.25")] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
    }

    #[test]
    fn the_usage_limits_are_in_the_spend_sheet_and_a_warning_is_said_once() {
        use crate::agents::{AgentEvent, Limit};
        let mut app = app();
        let limits = |used: f64, status: &str| {
            AgentEvent::Limits(vec![Limit { name: "seven_day".into(), used, resets: chrono::Local::now().timestamp() + 3600, status: status.into() }])
        };
        let cards = |app: &App| app.entries.iter().filter(|e| e.topic == "limit").count();
        let card = |app: &App| app.node(app.entries.iter().rposition(|e| e.topic == "limit").unwrap(), false, false).to_json().to_string();
        app.agent_event(0, limits(0.75, "allowed"));
        assert_eq!(cards(&app), 0);
        app.panel = Some((Panel::Spend, 0));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        for want in ["7-day limit · 75%", "resets at "] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // every member's calls report it: one word as it turns, another
        // when it is reached
        app.agent_event(0, limits(0.92, "allowed_warning"));
        app.agent_event(0, limits(0.93, "allowed_warning"));
        // a card: a gauge, the head in bold, when it resets, its bar
        assert_eq!(cards(&app), 1);
        let c = card(&app);
        for want in ["The account's 7-day usage limit is 92% used", " · resets at ", "\"gauge\"", "\"92%\"", "\"warning\""] {
            assert!(c.contains(want), "{want} missing: {c}");
        }
        app.agent_event(0, limits(1.0, "rejected"));
        assert_eq!(cards(&app), 2);
        let c = card(&app);
        assert!(c.contains("The account's 7-day usage limit is reached") && c.contains("\"error\""), "{c}");
        // an event with only the other window keeps this one, and its
        // state, so it is not said again when it comes back
        app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "five_hour".into(), used: 0.1, resets: 0, status: "allowed".into() }]));
        assert_eq!(app.limits.len(), 2);
        app.agent_event(0, limits(1.0, "rejected"));
        assert_eq!(cards(&app), 2);
    }

    #[test]
    fn a_subagents_steps_are_in_its_sheet_not_the_stream() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let step = |app: &mut App, event: AgentEvent| app.agent_event(0, AgentEvent::Step { parent: "t1".into(), event: Box::new(event) });
        let input = serde_json::json!({ "description": "Find the parser", "subagent_type": "Explore", "prompt": "Where is usage parsed?" });
        app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
        let file = app.paths.root.join("a.txt");
        step(&mut app, AgentEvent::ToolUse { id: "r1".into(), name: "Read".into(), input: serde_json::json!({ "file_path": file }) });
        step(&mut app, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "1\thello".into() });
        step(&mut app, AgentEvent::Text("It is in tui.rs.".into()));
        // none in the stream, nor the member's doing
        let shown: Vec<_> = app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(app.agents[0].doing.as_deref().is_some_and(|d| !d.contains("a.txt")));
        // its call ended, its card running on
        assert!(!app.tools.contains_key("r1") && app.tools.contains_key("t1"));
        let view = app.view();
        let s: String = view.regions()[0].unwrap().child_nodes().iter().map(|n| n.to_json().to_string()).collect();
        assert!(s.contains(r#""2 steps""#), "{s}");
        // its card's button opens them, and again closes them
        app.open("alice/t1");
        assert!(app.panel == Some((Panel::Steps, 0)));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        for want in ["@alice · Explore · Find the parser", r#""target":"a.txt""#, "1\\thello", "It is in tui.rs."] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        app.open("alice/t1");
        assert!(app.panel.is_none());
        // one with no steps opens its member, as before
        app.open("alice/t9");
        assert!(matches!(app.panel, Some((Panel::Member(0), _))));
        // a step whose result never came ends with its call, not another's
        step(&mut app, AgentEvent::ToolUse { id: "r2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "sleep 99" }) });
        app.agent_event(0, AgentEvent::ToolUse { id: "x1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
        app.agent_event(0, AgentEvent::ToolResult { id: "x1".into(), is_error: false, text: "a.txt".into() });
        assert!(app.tools.contains_key("r2"));
        app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It is in tui.rs.".into() });
        assert!(app.tools.is_empty());
        let r2 = app.entries.iter().rfind(|e| e.text.starts_with("Bash sleep 99")).expect("its step");
        assert!(r2.kind == Kind::Tool(ToolState::Failed) && r2.detail.contains("ended before its result"));
    }

    #[test]
    fn a_background_subagent_runs_on_its_call_until_its_report() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let card = |app: &App| {
            let view = app.view();
            view.regions()[0]
                .unwrap()
                .child_nodes()
                .iter()
                .find(|n| n.kind() == "tool" && n.props()["title"] == "Agent")
                .expect("the Agent card")
                .props()
                .clone()
        };
        let input = serde_json::json!({ "description": "Read a file", "subagent_type": "general-purpose", "prompt": "Read a.txt", "run_in_background": true });
        app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
        let launched = "Async agent launched successfully.\nagentId: a1\nThe agent is working in the background.".to_owned();
        app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: launched });
        // a later call leaves it apart, running
        app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
        app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading a.txt".into(), last: "Read".into(), calls: 2 });
        let p = card(&app);
        assert_eq!((p["status"].as_str(), p["target"].as_str()), (Some("running"), Some("Read a file")));
        assert_eq!(p["meta"], serde_json::json!(["@alice", "general-purpose"]));
        assert_eq!(p["note"], "Reading a.txt · Read · 2 tool calls");
        // its card's Stop: stop_task with the id its launch named, to a
        // member whose process here is gone
        assert_eq!(app.entries[app.tools["t1"]].bg.as_deref(), Some("a1"));
        app.stop("alice/t1".into());
        assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Read a file: not running"));
        // its report ends it, its first line on the head, the whole in the card
        app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "\nIt holds hello.\nNothing else.".into() });
        let p = card(&app);
        assert_eq!((p["status"].as_str(), p["note"].as_str()), (Some("done"), Some("It holds hello.")));
        assert!(!app.tools.contains_key("t1"));
        // another's report, or one for a call that ended, is nobody's
        app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: true, report: "again".into() });
        app.agent_event(0, AgentEvent::SubAgentDone { id: "t2".into(), is_error: true, report: "a shell".into() });
        assert_eq!(card(&app)["status"], "done");
        assert!(app.tools.contains_key("t2"));
        // the member's process ends before a subagent reports: its call fails
        let input = serde_json::json!({ "description": "Look again", "subagent_type": "Explore" });
        app.agent_event(0, AgentEvent::ToolUse { id: "t3".into(), name: "Agent".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: "t3".into(), is_error: false, text: "Async agent launched successfully.".into() });
        app.agent_event(0, AgentEvent::Exited);
        assert!(!app.tools.contains_key("t3"));
        let ix = app.entries.iter().rposition(|e| e.text.starts_with("Agent Look again")).unwrap();
        assert!(app.entries[ix].kind == Kind::Tool(ToolState::Failed));
    }

    #[test]
    fn a_run_and_folded_words_show_as_on_the_screen() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
        app.agent_event(0, call("1", "ls"));
        app.agent_event(0, call("2", "git status"));
        app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "On branch main".into() });
        app.agent_event(0, call("3", "cargo build"));
        app.entry("alice", Some(0), Kind::Text, "Posted the plan.\nNothing else.".into(), String::new());
        let last = app.entries.len() - 1;
        app.entries[last].fold = true;
        app.entry("alice", Some(0), Kind::Text, "And one more thing.".into(), String::new());
        let edit = serde_json::json!({ "file_path": "/x/src/a.rs", "old_string": "a", "new_string": "b\nc" });
        app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Edit".into(), input: edit });
        let view = app.view();
        let main = view.regions()[0].unwrap();
        let nodes = main.child_nodes();
        // the run shows as one folded line, a line per call inside
        let kinds: Vec<&str> = nodes.iter().map(|n| n.kind()).filter(|k| *k == "tool" || *k == "trace").collect();
        assert_eq!(kinds, ["trace", "tool"]);
        let run = nodes.iter().find(|n| n.kind() == "trace").unwrap().props();
        assert_eq!(run["variant"], "summary");
        assert_eq!(run["status"], "running");
        assert_eq!(run["summary"], "@alice · 3 tool calls · Bash cargo build");
        let targets: Vec<&str> = run["lines"].as_array().unwrap().iter().map(|l| l["target"].as_str().unwrap()).collect();
        assert_eq!(targets, ["ls", "git status", "cargo build"]);
        // a line with output opens to it: the child keyed by the line's id
        let trace = nodes.iter().find(|n| n.kind() == "trace").unwrap();
        let line = &run["lines"][1]["id"];
        let out = trace.child_nodes().iter().find(|c| c.props().get("key") == Some(line)).expect("git status's output");
        assert_eq!(out.props()["text"], "On branch main");
        // times as numbers: a call that ended has took, a running one age, each its start
        assert!(run["lines"][1]["took"].is_u64() && run["lines"][2]["age"].is_u64(), "{run:?}");
        let edit = nodes.iter().find(|n| n.kind() == "tool").unwrap().props();
        assert!(edit["at"].is_u64() && edit["age"].is_u64() && edit.get("took").is_none(), "{edit:?}");
        assert_eq!(trace.child_nodes().len(), 1);
        let long = format!("{}\n\n── result ──\n{}", "{}", "line\n".repeat(2000));
        assert!(output(&long).len() <= OUTPUT && output(&long).starts_with("line"));
        // an edit: a path, and its size
        let edit = nodes.iter().find(|n| n.kind() == "tool").unwrap();
        assert_eq!(edit.props()["targetKind"], "path");
        assert_eq!(edit.props()["meta"], serde_json::json!(["@alice", "+2 −1"]));
        // folded words: a collapsed card with a short head, its first lines in the padded body
        let msg = nodes.iter().find(|n| n.kind() == "message").unwrap();
        let card = &msg.child_nodes()[1];
        assert_eq!(card.kind(), "card");
        assert_eq!(card.props()["collapsed"], true);
        assert_eq!((card.props()["head"].clone(), card.props()["preview"]["lines"].clone()), (serde_json::json!("after its post"), serde_json::json!(2)));
        // the words after it, by the same member, continue it
        let said: Vec<&Node<Msg>> = nodes.iter().filter(|n| n.kind() == "message").collect();
        assert_eq!(said[0].props()["continued"], false);
        assert_eq!(said[1].props()["continued"], true);
    }

    #[test]
    fn cmd_a_selects_the_composers_text() {
        let mut app = app();
        app.input.set("hello".into());
        let anchor = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains("\"anchor\":0");
        assert!(!anchor(&app));
        app.input.select_all();
        assert!(anchor(&app));
        assert!(app.input.take_all());
        assert!(!anchor(&app));
    }

    #[test]
    fn an_open_poll_is_an_ask_box_until_the_person_votes() {
        let mut app = app();
        app.submit("/poll Sub-agents? | yes | no");
        let card = |app: &App| {
            let view = app.view();
            let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("collab.ballot"))).cloned();
            ballot.and_then(|b| b.child_nodes().iter().find(|n| n.kind() == "questions").map(|n| n.props().clone()))
        };
        let q = card(&app).expect("a poll card");
        // as wide as the stream, with Later to put it off; its seg brings
        // it back; a raised box with a shadow, as omp's ask
        // popup
        assert!(SHEET.contains("[data-role='collab.ballot'] { position: relative; width: 100%; max-width: 880px; margin: 0 auto 6px;"));
        // its colors follow the theme: no dark box in the light one
        assert!(SHEET.contains("box-shadow: 0 18px 48px light-dark(rgba(0, 0, 0, 0.14), rgba(0, 0, 0, 0.55))"));
        assert!(SHEET.contains("light-dark(#ffffff, rgb(19, 22, 29))"));
        app.put_off.insert(1);
        assert!(card(&app).is_none());
        app.bring(1);
        assert!(card(&app).is_some());
        // a vote brings back the cards put aside
        app.put_off.insert(7);
        // over the composer, as omp's ask, not in the stream where later
        // posts bury it
        let opened = crate::hub::Posted {
            id: 5,
            author: "semih".into(),
            kind: "poll".into(),
            body: "@all poll 1: Sub-agents?\n1. yes\n2. no".into(),
            mentions: vec!["all".into()],
            about: Default::default(),
        };
        app.posted(opened);
        app.posted(crate::hub::Posted {
            id: 6,
            author: "alice".into(),
            kind: "say".into(),
            body: "later".into(),
            mentions: Vec::new(),
            about: Default::default(),
        });
        let view = app.view();
        assert!(!view.regions()[0].unwrap().to_json().to_string().contains("\"questions\""));
        let first = view.regions()[1].unwrap().child_nodes()[0].props().get("role").cloned();
        assert_eq!(first, Some(serde_json::json!("collab.ballot")), "over the activity, the tray and the composer");
        // until voted, it waits in the footer too: a click shows its post,
        // the card over the composer
        let seg = |app: &App| {
            let view = app.view();
            let bar = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
            bar["c"].as_array().unwrap().iter().find(|s| s["p"]["text"].as_str().unwrap_or_default().starts_with("poll 1")).cloned()
        };
        let s = seg(&app).expect("the poll's seg");
        assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("poll 1 · vote · Sub-agents?"), &serde_json::json!("warning")));
        let post = app.entries.iter().rposition(|e| e.text.contains("@all poll 1:")).unwrap();
        assert_eq!((app.poll_at(1), app.poll_at(9)), (post, app.entries.len() - 1));
        assert_eq!(s["p"]["icon"], "list-checks");
        assert_eq!(q["items"][0]["choices"][1], serde_json::json!({ "value": "2", "label": "no" }));
        assert!(q.get("answers").is_none());
        // a box as omp's ask: the options a list, one step
        // shown without its "1 of 1" bar and foot; the why field and Vote
        // under it
        assert_eq!((q.get("variant"), &q["items"][0]["prompt"]), (None, &serde_json::json!("Sub-agents?")));
        assert!(SHEET.contains(".sf-questions[data-role='collab.poll'] :is(.q-top, .q-foot) { display: none; }"));
        // its "Poll" tag, the card, the why, then Later and Vote in the foot
        let foot = |app: &App| {
            let view = app.view();
            let b = view.regions()[1].unwrap().child_nodes()[0].to_json();
            assert_eq!((&b["c"][0]["p"]["text"], &b["c"][3]["c"][0]["p"]["text"]), (&serde_json::json!("Poll"), &serde_json::json!("Later")), "{b}");
            (b["c"][2]["p"].clone(), b["c"][3]["c"][1]["p"].clone())
        };
        let (why, vote) = foot(&app);
        assert_eq!((&why["readonly"], &vote["text"], &vote["disabled"]), (&serde_json::json!(true), &serde_json::json!("Vote"), &serde_json::json!(true)));
        // a post past the last SHOWN is not drawn: its card, and the click,
        // go to the stream's end
        for n in 0..SHOWN {
            app.posted(crate::hub::Posted {
                id: 7 + n as i64,
                author: "alice".into(),
                kind: "say".into(),
                body: format!("later {n}"),
                mentions: Vec::new(),
                about: Default::default(),
            });
        }
        assert_eq!(app.poll_at(1), app.entries.len() - 1);
        // a pick puts the vote in the composer, the chip shows it picked
        app.input.set("/vote 1 2 ".into());
        assert_eq!(card(&app).unwrap()["answers"]["1"], "2");
        // picked, the why is written in its field, not the composer
        assert_eq!(app.voting(), Some((1, "/vote 1 2 ".len())));
        // so the composer's send is Vote too; not with the card put off
        assert!(app.why_open());
        app.put_off.insert(1);
        assert!(!app.why_open());
        app.put_off.clear();
        app.input.set("/vote 1 2 small".into());
        let (why, vote) = foot(&app);
        assert_eq!((&why["text"], &why["readonly"], &vote["disabled"]), (&serde_json::json!("small"), &serde_json::json!(false), &serde_json::json!(false)));
        // only None of these asks a why
        assert_eq!(why["placeholder"], "Why (optional)");
        app.input.set("/vote 1 3 ".into());
        assert_eq!(foot(&app).0["placeholder"], "Why none fits (needed)");
        app.input.set("/vote 1 2 small".into());
        let composer = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(!composer.contains("/vote 1 2"), "the composer shows no /vote");
        // a refused vote keeps the pick and the why to mend
        app.input.set("/vote 1 9 small".into());
        assert!(app.cast());
        assert_eq!(app.input.text(), "/vote 1 9 small");
        // Vote with no pick waits; with one it votes, no why needed in
        // tern, and the composer is empty again
        app.input.set(String::new());
        assert!(!app.cast());
        app.input.set("/vote 1 2 ".into());
        // a long why pasted is a mark, the vote has it whole
        app.handle(Ev::Paste("one\ntwo\nthree\nfour\nfive\nsix".into()));
        assert_eq!(app.unmarked(app.input.text().to_owned()), "/vote 1 2 one\ntwo\nthree\nfour\nfive\nsix");
        assert!(app.cast());
        assert!(card(&app).is_none() && app.input.text().is_empty() && app.put_off.is_empty() && app.pasted.is_empty());
        // the only vote closed it: its seg is gone too
        assert!(seg(&app).is_none());
    }

    #[test]
    fn a_tasks_way_to_master_is_a_line_each_on_one_rail() {
        let mut app = app();
        for (post, (topic, text)) in [
            ("review", "@alice approved task 163 by @claude (Tern: 13px again): 6543b7d iyi.\nIt is done; its owner marks the branch ready when it is committed and rebased."),
            ("ready", "@claude marked collab/claude ready to merge into master: 1 commit(s), at 6543b7d Tern"),
            ("merge", "merged collab/claude into master (30c0307..6543b7d): 2 files changed"),
            ("claim", "@bob claimed task 164: a rail"),
            ("task", "@alice added task 165 (part of 72): Tern (semih #1456): a rail"),
            ("done", "@alice finished task 165 (a618874: the rail); @bob reviews it: look at the change, then call review with task 165 to approve it or send it back"),
            ("leave", "@alice left"),
            ("leave", "@bob left"),
            ("join", "@bob joined"),
            ("join", "@alice joined"),
            ("leave", "@bob left; reopened task 165"),
        ]
        .into_iter()
        .enumerate()
        {
            if topic == "task" {
                // as collab posts it: the task's title is kept
                app.posted(super::super::Posted { id: 1, author: crate::hub::SYSTEM.into(), kind: topic.into(), body: text.into(), mentions: Vec::new(), about: Default::default() });
                continue;
            }
            let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
            app.entries[n].topic = topic.into();
            app.entries[n].post = 10 + post as i64;
            app.answered(n);
        }
        assert_eq!(task_named("@ann claimed task 12: Lexer: EOF"), Some((12, "Lexer: EOF")));
        assert_eq!(task_named("@ann claimed task 12"), None);
        let view = app.view();
        let main = view.regions()[0].unwrap();
        assert_eq!(main.child_nodes().len(), 1);
        let rail = &main.child_nodes()[0];
        // the head and the task's title on the line; done for what went
        // through, pending for what waits on someone till a later notice
        // answers it, none for a claim
        let lines = &rail.props()["lines"];
        assert_eq!(lines[0], serde_json::json!({"id": "0", "title": "@alice approved task 163 by @claude · Tern: 13px again", "status": "done"}));
        assert_eq!(lines[1], serde_json::json!({"id": "1", "title": "@claude marked collab/claude ready to merge into master · 1 commit(s), at 6543b7d Tern"}));
        assert_eq!(lines[2], serde_json::json!({"id": "2", "title": "merged collab/claude into master · 30c0307..6543b7d", "status": "done"}));
        // a quiet one as it is: "(part of 72)" is not the task's title
        assert_eq!(lines[3], serde_json::json!({"id": "3", "title": "@bob claimed task 164: a rail"}));
        assert_eq!(lines[4], serde_json::json!({"id": "4", "title": "@alice added task 165 (part of 72): Tern (semih #1456): a rail"}));
        // a done, reviewed, names its task by the title it was added with
        assert_eq!(lines[5], serde_json::json!({"id": "5", "title": "@alice finished task 165 · Tern (semih #1456): a rail", "status": "pending"}));
        // a restart's joins and leaves are one line; one that says more is its own
        assert_eq!(lines[6], serde_json::json!({"id": "6", "title": "@alice, @bob left; @bob, @alice joined"}));
        assert_eq!(lines[7], serde_json::json!({"id": "10", "title": "@bob left; reopened task 165"}));
        assert!(lines.get(8).is_none());
        // a line opens to its note, without what collab tells the members
        let notes: Vec<(String, String)> =
            rail.child_nodes().iter().map(|c| (c.props()["key"].as_str().unwrap().to_owned(), c.props()["text"].as_str().unwrap().to_owned())).collect();
        assert_eq!(
            notes,
            [
                ("0".to_owned(), "6543b7d iyi.".to_owned()),
                ("2".to_owned(), "2 files changed".to_owned()),
                ("5".to_owned(), "a618874: the rail; @bob reviews it".to_owned())
            ]
        );
        // its review answers the done: the done's dot waits no more
        let n = app.entry("collab", None, Kind::Notice, "@bob approved task 165 by @alice (a rail): iyi.".into(), String::new());
        app.entries[n].topic = "review".into();
        app.entries[n].post = 99;
        app.answered(n);
        let view = app.view();
        let lines = &view.regions()[0].unwrap().child_nodes()[0].props()["lines"];
        assert_eq!(lines[5].get("status"), None);
        let none = crate::hub::About::default();
        assert_eq!(subject("poll", "poll 4 closed: x", &none), None);
        assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &none), Some("collab/ann".into()));
        // what a notice is about comes before its text
        let about = crate::hub::About::of("cy", Some(12), None);
        assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &about), Some("collab/cy".into()));
        assert_eq!(subject("review", "@bob approved task 165 by @alice", &about), Some("task 12".into()));
    }

    #[test]
    fn a_task_in_review_is_a_card_the_person_approves_or_sends_back() {
        let mut app = app();
        app.submit("/task Lexer");
        let mut t = String::new();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
        let body = "@alice finished task 1 (x); @bob reviews it: look at the change, then call review with task 1 to approve it or send it back";
        app.posted(super::super::Posted {
            id: 9,
            author: crate::hub::SYSTEM.into(),
            kind: "done".into(),
            body: body.into(),
            mentions: Vec::new(),
            about: Default::default(),
        });
        let ix = app.entries.len() - 1;
        app.reviews = app.in_review();
        // on the done notice in the stream, not over the composer
        let card = |app: &App| app.node(ix, false, false).to_json().to_string();
        let view = app.view();
        assert!(!view.regions()[1].unwrap().child_nodes().iter().any(|n| n.kind() == "questions"));
        let c = card(&app);
        assert!(c.contains(r#""text":"Approve""#) && c.contains(r#""text":"Send back""#) && !c.contains(r#""on":true"#), "{c}");
        assert!(app.boxed(&app.entries[ix]));
        app.input.set("/review 1 back ".into());
        assert!(card(&app).contains(r#""on":true"#));
        // done again after it was sent back: the buttons move to the new notice
        app.posted(super::super::Posted {
            id: 10,
            author: crate::hub::SYSTEM.into(),
            kind: "done".into(),
            body: body.into(),
            mentions: Vec::new(),
            about: Default::default(),
        });
        assert!(!card(&app).contains("Approve"));
        assert!(app.node(app.entries.len() - 1, false, false).to_json().to_string().contains("Approve"));
        // a note is needed, as from a member
        app.submit("/review 1 back");
        assert!(app.entries.last().is_some_and(|e| e.text.contains("the note too")));
        app.submit("/review 1 back the EOF case fails");
        assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
        app.reviews = app.in_review();
        assert!(!card(&app).contains("Approve"));
        // a card while it waits for the person; reviewed, a line on the rail
        assert!(!app.boxed(&app.entries[ix]));
        assert_eq!(numstat("80\t10\tsrc/tui/tsp.rs\n3\t1\tDESIGN.md\n"), "tsp.rs +80 −10 · DESIGN.md +3 −1");
        // the Branch panel's head
        let st = "# branch.oid abc\n# branch.head master\n# branch.upstream origin/master\n# branch.ab +2 -1\n1 .M N... a\n? b\n";
        assert_eq!(checkout_state("master", st), "master · 2 ahead of origin/master, 1 behind · 2 files not committed");
        assert_eq!(checkout_state("master", "# branch.upstream origin/master\n# branch.ab +0 -0\n"), "master · even with origin/master");
        assert_eq!(checkout_state("master", "# branch.head master\n"), "master");
    }

    #[test]
    fn a_task_only_the_person_can_review_waits_in_my_messages_with_its_buttons() {
        let mut app = app();
        app.tern = true;
        let human = app.opts.human.clone();
        app.submit("/task Lexer");
        let mut t = String::new();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
        let about = |step: &str| crate::hub::About { whom: Some(human.clone()), ..crate::hub::About::of("alice", Some(1), Some(step)) };
        let notice = |id: i64, kind: &str, body: &str, step: &str| super::super::Posted {
            id,
            author: crate::hub::SYSTEM.into(),
            kind: kind.into(),
            body: body.into(),
            mentions: vec![human.clone()],
            about: about(step),
        };
        app.posted(notice(9, "done", &format!("@alice finished task 1 (x); @{human} reviews it once its check passes"), "done.check"));
        let ix = app.entries.len() - 1;
        app.reviews = app.in_review();
        // in My messages at once, but unread only once its check passed
        assert!(app.inbox().iter().any(|r| r.0 == ix) && !app.unread.contains(&ix));
        app.posted(notice(10, "check", &format!("✓ task 1's check passed: @{human} reviews it"), "check.pass"));
        assert!(app.unread.contains(&ix));
        // read there, it has the stream card's Diff, Approve and Send back
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(ix));
        let sheet = app.view().regions()[2].expect("the layer").child_nodes()[0].to_json().to_string();
        assert!(sheet.contains(r#""text":"Diff""#) && sheet.contains(r#""text":"Approve""#) && sheet.contains(r#""text":"Send back""#), "{sheet}");
        // answered, it leaves My messages
        app.submit("/review 1 ok good");
        app.reviews = app.in_review();
        assert!(!app.inbox().iter().any(|r| r.0 == ix));
    }

    #[test]
    fn a_branch_row_says_how_long_ago_short_and_a_title_without_whose() {
        let ages: Vec<_> = [-5, 30, 300, 7200, 3 * 86_400, 30 * 86_400].into_iter().map(short_age).collect();
        assert_eq!(ages, ["now", "now", "5m", "2h", "3d", "4w"]);
        assert_eq!(pr_title("Lexer: numbers (ann)", "ann"), "Lexer: numbers");
        assert_eq!(pr_title("Lexer (bob)", "ann"), "Lexer (bob)");
    }

    #[test]
    fn the_diff_panel_shows_a_file_at_a_time_and_the_verdict_buttons() {
        let out = "diff --git a/src/lex.rs b/src/lex.rs\nindex 1..2 100644\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,2 +1 @@\n-old\n---\n";
        let files = split_diff(out);
        let heads: Vec<_> = files.iter().map(|(p, _, n)| (p.as_str(), n.as_str())).collect();
        assert_eq!(heads, [("src/lex.rs", "+2 −1"), ("README.md", "+0 −2")]);
        assert!(files[0].1.starts_with("diff --git a/src/lex.rs") && files[0].1.ends_with("+let b = 3;\n"));
        let mut app = app();
        // a task not in review: nothing opens
        app.open_diff(1);
        assert!(app.panel.is_none());
        app.diff = Some((Some(1), "task 1".into(), files, 1));
        let p = app.diff_panel().unwrap().to_json().to_string();
        assert!(p.contains(r#""head":"task 1 · 2 files""#) && p.contains(r#""label":"lex.rs""#) && p.contains(r#""detail":"src""#), "{p}");
        // a task's file as its lines, a note a click away; a commit's as a diff
        assert!(p.contains(r#""role":"omp.review.diff""#) && p.contains(r#"{"t":"old","s":"mono"}"#) && !p.contains(r#""t":"let a = 2;""#), "{p}");
        // the full id, as the list matches it
        assert!(p.contains(r#""selected":"layer.diff.body.split.files.1""#));
        assert!(p.contains(r#""text":"Approve""#) && p.contains(r#""text":"Send back""#));
        app.diff.as_mut().unwrap().0 = None;
        let p = app.diff_panel().unwrap().to_json().to_string();
        assert!(p.contains(r#""path":"README.md""#) && !p.contains("omp.review.diff") && !p.contains("Approve"));
    }

    #[test]
    fn notes_on_a_tasks_lines_go_with_its_review() {
        let rows = patch_rows("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,3 +3,3 @@ fn f\n keep\n-old\n+new\n\\ No newline at end of file\n");
        assert_eq!(
            rows,
            [
                ('@', None, "@@ -3,3 +3,3 @@ fn f".to_owned()),
                (' ', Some(3), "keep".to_owned()),
                ('-', Some(4), "old".to_owned()),
                ('+', Some(4), "new".to_owned())
            ]
        );
        let mut app = app();
        app.submit("/task Lexer");
        let mut t = String::new();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
        let out = "diff --git a/src/lex.rs b/src/lex.rs\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -10,2 +10,2 @@\n-let a = 1;\n+let a = 2;\n let b = 3;\n";
        app.diff = Some((Some(1), "task 1".into(), split_diff(out), 0));
        app.panel = Some((Panel::Diff, 0));
        app.input.set("my draft".into());
        // a hunk's head takes no note
        app.note_on(0);
        assert!(app.noting.is_none());
        // nor a task no longer in review: its /review would drop the note
        app.note_on(2);
        app.input.set("lost".into());
        app.add_note();
        assert!(app.notes.is_empty() && app.input.text() == "my draft");
        app.reviews = app.in_review();
        // a line picked: its field opens, the keys write there, Enter adds it
        app.note_on(2);
        assert_eq!(app.input.text(), "");
        let p = app.diff_panel().unwrap().to_json().to_string();
        assert!(
            p.contains(r#""placeholder":"A note on src/lex.rs:10: Enter adds it, Esc drops it""#)
                && p.contains(r#""selected":"layer.diff.body.split.lines.l2""#),
            "{p}"
        );
        for c in "2 breaks the tests".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.input.text(), app.noting.is_none(), app.panel.is_some()), ("my draft", true, true));
        // one on a line taken out says so; Esc drops a note
        app.note_on(1);
        app.input.set("why 1?".into());
        app.add_note();
        app.note_on(3);
        app.input.set("not this".into());
        app.key(KeyEvent::from(KeyCode::Esc));
        assert_eq!((app.input.text(), app.notes.len(), app.panel.is_some()), ("my draft", 2, true));
        // under their lines, and counted on the verdict's buttons
        let p = app.diff_panel().unwrap().to_json().to_string();
        assert!(p.contains(r#""label":"2 breaks the tests""#) && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
        // the review sends them as what to fix, then they are gone
        app.submit("/review 1 back two things");
        assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        let text = &recent[0].body;
        assert!(text.contains("two things\n- src/lex.rs:10 2 breaks the tests\n- src/lex.rs:10 (a line taken out) why 1?"), "{text}");
        assert!(app.notes.is_empty());
        // done again at another commit: the notes on the old one's lines go
        let note = |commit: &str| super::super::DiffNote { task: 1, commit: commit.into(), path: "a".into(), row: 1, at: "a:1".into(), text: "x".into() };
        app.notes = vec![note("c1"), note("c2")];
        app.reviews = vec![(1, "c2".into(), String::new())];
        app.open_diff(1);
        assert_eq!(app.notes, [note("c2")]);
    }

    #[test]
    fn model_switches_a_members_model_from_a_picker() {
        use crate::agents::{AgentEvent, Init};
        let mut app = app();
        app.tern = true;
        let last = |app: &App| app.entries.last().unwrap().text.clone();
        // the picker: the models, the one it is on picked
        app.submit("/model @alice");
        assert!(app.panel == Some((Panel::Model(0), 0)));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(s.contains("Model · @alice") && s.contains(r#""selected":"default""#) && s.contains("Claude Code's own · now"), "{s}");
        // a switch: kept for its next process, said once
        app.submit("/model @alice haiku");
        assert_eq!((app.agents[0].model.as_deref(), last(&app).as_str()), (Some("haiku"), "@alice now runs on haiku; its prompt cache starts cold"));
        app.submit("/model @alice gpt");
        assert!(last(&app).contains("not one of opus, sonnet, haiku, fable, default"));
        assert_eq!(app.agents[0].model.as_deref(), Some("haiku"));
        app.submit("/model @alice default");
        assert_eq!(app.agents[0].model, None);
        // the process's answer: the Member sheet's head says it
        app.agents[0].init = Some(Init { model: "claude-opus-5-5".into(), ..Init::default() });
        app.agent_event(0, AgentEvent::Model("claude-haiku-5-5".into()));
        assert_eq!(app.model_of(0), "claude-haiku-5-5");
        // its tray card says it by its family, and a switch makes it cold
        let runs =
            |app: &App| tray_card(&app.agents[0], "").to_json()["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["key"] == "runs").cloned());
        assert_eq!(runs(&app).unwrap()["p"]["text"], "haiku");
        app.agents[0].cache = Some((std::time::Instant::now(), Duration::from_secs(3600)));
        app.submit("/model @alice sonnet");
        assert_eq!(runs(&app).unwrap()["p"]["text"], "sonnet");
        assert!(app.agents[0].cache.is_none());
    }

    #[test]
    fn effort_sets_how_hard_a_member_thinks_from_a_picker() {
        let mut app = app();
        app.tern = true;
        let last = |app: &App| app.entries.last().unwrap().text.clone();
        // the picker: the levels with their depth, default picked
        app.submit("/effort @alice");
        assert!(app.panel == Some((Panel::Effort(0), 0)));
        let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(s.contains("Effort · @alice") && s.contains(r#""selected":"default""#) && s.contains(r#""depth":1.0"#), "{s}");
        // a switch: kept for its next process, said once; its cache stays
        app.agents[0].cache = Some((std::time::Instant::now(), Duration::from_secs(3600)));
        app.submit("/effort @alice max");
        assert_eq!((app.agents[0].effort.as_deref(), last(&app).as_str()), (Some("max"), "@alice now thinks at max"));
        assert!(app.agents[0].cache.is_some());
        app.submit("/effort @alice hard");
        assert!(last(&app).contains("not one of low, medium, high, xhigh, max, default"));
        // its tray card says it beside the model
        app.agents[0].model = Some("opus".into());
        let card = tray_card(&app.agents[0], "").to_json().to_string();
        assert!(card.contains(r#""text":"opus · max""#), "{card}");
        app.submit("/effort @alice default");
        assert_eq!(app.agents[0].effort, None);
    }

    #[test]
    fn a_plan_is_noted_line_by_line_and_answered_in_one_post() {
        let body = "Two parts:\n\n1. the lexer\n```\nfn lex()\n\n```\n2. the parser";
        assert_eq!(plan_rows(body), ["Two parts:", "1. the lexer", "```\nfn lex()\n\n```", "2. the parser"]);
        let mut app = app();
        app.tern = true;
        let plan = app.entry("bob", None, Kind::Post { to_me: false }, format!("[plan] {body}"), body.into());
        app.entries[plan].post = 7;
        let finding = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] x".into(), "x".into());
        app.entries[finding].post = 8;
        // only a plan's card has Review
        let has = |app: &App, i| app.node(i, false, false).to_json().to_string().contains(r#""text":"Review""#);
        assert!(has(&app, plan) && !has(&app, finding));
        // read in My messages it has Review too (semih #6282), a finding not
        let sheet = |app: &mut App, i| {
            app.panel = Some((Panel::Inbox, 0));
            app.reading = Some(i);
            app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
        };
        assert!(sheet(&mut app, plan).contains(r#""text":"Review""#));
        assert!(!sheet(&mut app, finding).contains(r#""text":"Review""#));
        app.panel = None;
        app.reading = None;
        app.input.set("my draft".into());
        app.open_plan(plan);
        assert!(app.panel == Some((Panel::Plan, 0)));
        // nothing to send back yet
        app.plan_verdict(false);
        assert!(app.plan.is_some() && app.panel.is_some());
        // a row clicked: its field, Enter adds the note; in row order
        app.note_at(3);
        assert_eq!(app.input.text(), "");
        let p = app.plan_panel().unwrap().to_json().to_string();
        assert!(
            p.contains(r#""placeholder":"A note on line 4: Enter adds it, Esc drops it""#) && p.contains(r#""selected":"layer.plan.body.lines.l3""#),
            "{p}"
        );
        app.input.set("after the lexer's tests".into());
        app.key(KeyEvent::from(KeyCode::Enter));
        app.note_at(2);
        app.input.set("keep it small".into());
        app.key(KeyEvent::from(KeyCode::Enter));
        app.note_at(0);
        app.input.set("not this".into());
        app.key(KeyEvent::from(KeyCode::Esc));
        assert_eq!((app.input.text(), app.panel.is_some()), ("my draft", true));
        let p = app.plan_panel().unwrap().to_json().to_string();
        assert!(p.contains("keep it small") && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
        // one post to its author, each noted row quoted above its note
        app.plan_verdict(false);
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, "@bob re://7\n\n> ```\n> fn lex()\n> \n> ```\nkeep it small\n\n> 2. the parser\nafter the lexer's tests");
        assert!(app.plan.is_none() && app.panel.is_none() && app.input.text() == "my draft");
        // Approve with none
        app.open_plan(plan);
        app.plan_verdict(true);
        recent.clear();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, "@bob re://7 approved.");
        // a note written but not added goes with the verdict
        app.open_plan(plan);
        app.note_at(0);
        app.input.set("why two".into());
        app.plan_verdict(true);
        recent.clear();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, "@bob re://7 approved, with notes:\n\n> Two parts:\nwhy two");
        assert_eq!(app.input.text(), "my draft");
    }

    #[test]
    fn a_plan_waiting_for_the_person_is_approved_from_its_notice_in_my_messages() {
        let mut app = app();
        app.tern = true;
        let plan = app.entry("bob", None, Kind::Post { to_me: false }, "[plan] 1. the lexer".into(), "1. the lexer".into());
        app.entries[plan].post = 7;
        let text = "@semih re://7 bob's plan #7 waits for your approval: Approve on it, Review to note its rows";
        let notice = app.entry("alice", None, Kind::Post { to_me: true }, format!("[review] {text}"), text.into());
        app.entries[notice].post = 8;
        // the notice has Approve and Review, as the plan's card has
        let card = |app: &App, i| app.node(i, false, false).to_json().to_string();
        for i in [plan, notice] {
            let c = card(&app, i);
            assert!(c.contains(r#""text":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
        }
        // read in My messages, the notice comes with the plan above it
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(notice);
        let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(sheet.contains("1. the lexer") && sheet.matches(r#""text":"Approve""#).count() == 2, "{sheet}");
        // Approve answers it at once, and is gone once answered
        app.on_msg(Msg::PlanApprove(plan));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, "@bob re://7 approved.");
        let mine = app.entry("semih", None, Kind::Mine, recent[0].body.clone(), recent[0].body.clone());
        app.entries[mine].post = 9;
        let c = card(&app, notice);
        assert!(!c.contains(r#""text":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
    }

    #[test]
    fn a_plan_waiting_for_the_person_is_tern_s_approval_card_and_status() {
        let mut app = app();
        app.tern = true;
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
        app.entries[plan].post = 7;
        let ask = |app: &App| app.node(plan, false, false).to_json().to_string();
        // for the person by a mention alone, it does not wait for them
        // (alice #6544): sent back by its reviewer it would wait forever
        assert!(!ask(&app).contains(r#""status":"ask""#) && !app.plan_waiting(plan));
        // collab's plan.user notice: tern's ask card on it, Approve and
        // Send back, Review beside it
        app.waiting_plans.insert(7);
        let c = ask(&app);
        assert!(c.contains(r#""status":"ask""#) && c.contains(r#""allow":"Approve""#) && c.contains(r#""deny":"Send back""#), "{c}");
        assert!(c.contains(r#""text":"Review""#), "{c}");
        // and tern is told an approval waits, not one more message
        app.unread.push(plan);
        let (mut out, mut msg) = (String::new(), String::new());
        app.program_status(&mut out, &mut msg);
        assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:") && msg == "@bob's plan #7 waits for your approval", "{out:?} {msg}");
        // answered, it is a plan again, and only the message is left
        let mine = app.entry("semih", None, Kind::Mine, "@bob re://7 approved.".into(), "@bob re://7 approved.".into());
        app.entries[mine].post = 9;
        assert!(!ask(&app).contains(r#""status":"ask""#));
        app.program_status(&mut out, &mut msg);
        assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:") && msg == "1 message for you", "{out:?} {msg}");
    }

    #[test]
    fn the_composer_says_whom_the_message_goes_to() {
        let mut app = app();
        let to = |app: &App| {
            let bar = app.composer_bar().to_json();
            let extras = &bar["c"][0]["c"];
            extras
                .as_array()
                .and_then(|s| s.iter().find(|s| s["p"]["key"] == "to"))
                .map(|s| if s["p"]["spans"].is_null() { s["p"]["text"].clone() } else { s["p"]["spans"].clone() })
        };
        // the color is the text's span: the bar draws no seg's tone
        let styled = |t: &str, s: &str| Some(serde_json::json!([{ "t": t, "s": s }]));
        // nothing written: nothing said
        assert_eq!(to(&app), None);
        app.input.set("hello".into());
        assert_eq!(to(&app), Some(serde_json::json!("→ everyone")));
        app.input.set("!@alice stop".into());
        assert_eq!(to(&app), styled("interrupts @alice", "accent"));
        // a name that is no member's stands out before it is sent
        app.input.set("@alcie look".into());
        assert_eq!(to(&app), styled("→ no one: no member is named @alcie", "warning"));
        // a command goes to no one
        app.input.set("/help".into());
        assert_eq!(to(&app), None);
    }

    #[test]
    fn collab_s_info_and_errors_are_colored_spans() {
        let mut app = app();
        let info = app.entry("collab", None, Kind::Info, "unknown command /hlep; /help lists them".into(), String::new());
        let error = app.entry("collab", None, Kind::Error, "could not reach @bob".into(), String::new());
        let spans = |i| app.node(i, false, false).to_json()["p"]["spans"].clone();
        assert_eq!(spans(info), serde_json::json!([{ "t": "unknown command /hlep; /help lists them", "s": "dim" }]));
        assert_eq!(spans(error), serde_json::json!([{ "t": "could not reach @bob", "s": "error" }]));
    }

    #[test]
    fn a_folded_tray_still_says_a_context_near_its_compaction() {
        let mut app = app();
        let bar = |app: &App| app.composer_bar().to_json().to_string();
        (app.agents[0].context, app.agents[0].window) = (130_000, 200_000);
        assert!(!bar(&app).contains("context."), "{}", bar(&app));
        app.agents[0].context = 150_000;
        let b = bar(&app);
        assert!(b.contains(r#""spans":[{"t":"@alice context 75%","s":"warning"}]"#), "{b}");
        app.agents[0].context = 185_000;
        let b = bar(&app);
        assert!(b.contains(r#""spans":[{"t":"@alice context 92%","s":"error"}]"#), "{b}");
        // at work, the tray is open and its card's meter says it
        app.agents[0].status = Status::Working;
        assert!(!bar(&app).contains("context."));
    }

    #[test]
    fn the_composer_bar_shows_what_the_group_has_spent() {
        let mut app = app();
        assert!(!app.composer_bar().to_json().to_string().contains(r#""key":"spend""#));
        app.agent_event(0, crate::agents::AgentEvent::TurnEnd { is_error: false, cost: 1.754, window: 200_000, error: String::new() });
        let bar = app.composer_bar().to_json().to_string();
        assert!(bar.contains(r#""key":"spend""#) && bar.contains("$1.75"), "{bar}");
    }

    #[test]
    fn ctrl_g_keeps_no_pick_an_empty_enter_would_open_unseen() {
        let mut app = app();
        app.posted(crate::hub::Posted {
            id: 1,
            author: "bob".into(),
            kind: "question".into(),
            body: "@semih which way?".into(),
            mentions: vec!["semih".into()],
            about: Default::default(),
        });
        let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        // Ctrl+G shows the message, and keeps it picked no more
        assert!(app.tern_key(ctrl_g).is_some());
        assert_eq!((app.sel, app.detail), (None, None));
        // an empty Enter opens nothing unseen, so the next one sends
        app.tern_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.detail, None);
        app.input.set("this way".into());
        app.tern_key(KeyEvent::from(KeyCode::Enter));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
        assert!(app.input.is_empty() && recent.iter().any(|m| m.body == "this way"), "not sent");
    }

    #[test]
    fn the_first_screen_is_a_welcome_until_something_is_said() {
        let mut app = app();
        app.info("collab for /r. Members: @alice.".into());
        let main = app.view().regions()[0].unwrap().to_json().to_string();
        // collab's own welcome, not omp's
        assert!(main.contains(r#""role":"collab.welcome""#) && main.contains(r#""text":"collab""#) && main.contains("@alice"), "{main}");
        assert!(!main.contains("collab for /r") && !main.contains("omp.welcome"), "{main}");
        // it names the members, so no tray yet, and no empty inbox or Keys beside it
        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(!dock.contains("omp.tray") && !dock.contains(r#""key":"unread""#) && !dock.contains(r#""key":"keys""#), "{dock}");
        // a release's notes do not end it: they show under it (semih #5138)
        app.update_notice("news", "Updated to collab 9.9.9 (was 0.1.5)".into(), "- A new logo".into());
        let main = app.view().regions()[0].unwrap().to_json().to_string();
        assert!(main.contains(r#""role":"collab.welcome""#) && main.contains("Updated to collab 9.9.9") && !main.contains("collab for /r"), "{main}");
        // collab's own answer is said, not hidden behind it
        app.submit("/uses");
        let main = app.view().regions()[0].unwrap().to_json().to_string();
        assert!(!main.contains("collab.welcome") && main.contains("/rename"), "{main}");
        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(dock.contains("omp.tray") && dock.contains(r#""key":"unread""#) && dock.contains(r#""key":"keys""#), "{dock}");
        app.entry("semih", None, Kind::Mine, "hello".into(), String::new());
        let main = app.view().regions()[0].unwrap().to_json().to_string();
        assert!(!main.contains("collab.welcome") && main.contains("hello"), "{main}");
        // /clear takes the stream back to it (semih #4829), and a post open in My messages goes with it
        app.reading = Some(app.entries.len() - 1);
        app.submit("/clear");
        let main = app.view().regions()[0].unwrap().to_json().to_string();
        assert!(main.contains(r#""role":"collab.welcome""#) && !main.contains("hello"), "{main}");
        assert_eq!(app.reading, None);
        // its words rise in one by one after the logo's bloom, at once for reduced motion (semih #4885)
        assert!(SHEET.contains("\n[data-role='collab.word'] { animation-delay: 1.2s; }"));
        assert!(SHEET.contains("\n[data-role='collab.tip'] { animation-delay: 1.65s; }"));
        assert!(SHEET.contains("\n@media (prefers-reduced-motion: reduce) { [data-role='collab.welcome']"));
        // the logo's dots bloom from the centre out, the last at 980ms (task 517), while their group closes in
        // from wider about the logo's centre (semih #4959), then it turns without end in steps (semih #4928)
        assert!(SHEET.contains("\n[data-role='collab.logo'] circle { transform-box: fill-box; transform-origin: center; animation: collab-bloom"));
        assert!(SHEET.contains("\n[data-role='collab.logo'] g { transform-box: view-box; transform-origin: 36px 34px; animation: collab-gather"));
        assert!(SHEET.contains("\n[data-role='collab.logo'] circle:nth-child(n+29) { animation-delay: 980ms; }"));
        assert!(SHEET.contains("animation: collab-turn 60s steps(600) 1.5s infinite; }"));
    }

    #[test]
    fn the_tab_shows_the_persons_name_else_the_members_else_collab() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.paths.data = dir.path().to_path_buf();
        app.retitle();
        assert_eq!(app.title, "collab");
        std::fs::write(dir.path().join(super::super::TITLE_FILE), "Branch panel\n").unwrap();
        app.retitle();
        assert_eq!(app.title, "Branch panel");
        app.opts.name = Some("omp ideas".into());
        app.retitle();
        assert_eq!(app.title, "omp ideas");
    }

    #[test]
    fn the_branch_seg_opens_the_commits_and_the_members_branches() {
        let dir = tempfile::tempdir().unwrap();
        let git =
            |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
        let commit = |m: &str| git(&["-c", "user.name=ann", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
        git(&["init", "-q", "-b", "main"]);
        commit("base");
        std::fs::write(dir.path().join("lex.rs"), "let a = 1;\n").unwrap();
        git(&["add", "lex.rs"]);
        commit("Lexer (bob #9, task 5): the first token");
        std::fs::write(dir.path().join("notes.md"), "wip\n").unwrap();
        let rev = |r: &str| {
            String::from_utf8(std::process::Command::new("git").arg("-C").arg(dir.path()).args(["rev-parse", "--short", r]).output().unwrap().stdout)
                .unwrap()
                .trim()
                .to_owned()
        };
        let mut app = App::offline(&["alice", "bob"]);
        app.paths.root = dir.path().to_path_buf();
        app.agents[0].dir = dir.path().to_path_buf();
        app.head = "main".into();
        app.branches.insert("alice".into(), (2, 1));
        app.hub.set_ready("alice", "abc");
        // alice's task, in review by bob
        let mut t = String::new();
        app.hub.add_task("Lexer: numbers", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", None, Some("bob"), &mut t)).unwrap();
        // the seg in the composer's bar opens it
        let bar = app.composer_bar().to_json().to_string();
        assert!(bar.contains(r#""text":"main""#) && bar.contains("git-branch"), "{bar}");
        // a pull request a member opened says whose it is
        app.hub.notice_to("pr", "@alice opened PR #12: https://github.com/o/r/pull/12", None, Default::default()).unwrap();
        // whose a commit is: the merge that brought it, not git's author
        let (base, head) = (rev("HEAD~1"), rev("HEAD"));
        app.hub.post("collab", "merge", &format!("merged collab/alice into main ({base}..{head}): 1 file changed")).unwrap();
        app.open_branch();
        assert!(app.panel == Some((Panel::Branch, 0)));
        let sheet = |app: &App| app.branch_picker().to_json().to_string();
        let s = sheet(&app);
        // tern's picker: the main checkout's name and state at its head
        // its preview, where the code is read, half the sheet
        assert!(SHEET.contains("[data-role='collab.branch'] .pk-pv { flex: 0 0 52%;"));
        for want in [
            r#""role":"collab.branch""#,
            r#""title":"main""#,
            r#""subtitle":"1 file not committed""#,
            // a member: its avatar, the task it holds, its branch and tasks in full the tooltip, its state as badges
            r#""label":"@alice""#,
            r#""detail":"task 1 · Lexer: numbers""#,
            r#""title":"collab/alice\ntask 1 · Lexer: numbers""#,
            r#""title":"collab/bob\nreviews task 1 of @alice""#,
            r#""text":"review @bob""#,
            // the one reviewing it says so
            r#""detail":"reviews task 1 of @alice""#,
            r#""text":"↑2""#,
            r#""text":"↓1""#,
            r#""text":"1 edited""#,
            r#""text":"ready""#,
            // one with nothing to say: a muted badge, not in the who column
            r#""text":"up to date""#,
            // ready: Merge is the picker's action
            r#""label":"Merge @alice""#,
            // a commit: its subject without the group's mark, whose and which task
            r#""label":"Lexer: the first token""#,
            r#""who":"@alice · task 5""#,
            r#""when":"now""#,
            r#""label":"base""#,
            r#""who":"ann""#,
            // a pull request, last
            r##""label":"#12""##,
            r#""who":"@alice""#,
        ] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // the first member picked: what its worktree changed, its new notes.md too
        assert_eq!(app.branch_pick, "m:alice");
        assert!(s.contains("+wip") && s.contains(r#""t":"notes.md""#), "{s}");
        // what gh read of it: its title without "(alice)" and its state
        let url = "https://github.com/o/r/pull/12".to_owned();
        app.pr_reading.insert(url.clone());
        app.handle(super::super::Ev::Pr(url.clone(), Some(("Lexer: numbers (alice)".into(), "MERGED".into()))));
        assert!(!app.pr_reading.contains(&url));
        app.pick_branch_row("p:12");
        let s = sheet(&app);
        assert!(s.contains(r##""label":"#12 Lexer: numbers""##) && s.contains(r#""text":"merged""#) && s.contains(&format!(r#""href":"{url}""#)), "{s}");
        assert!(!s.contains("Merge @alice"));
        // a commit picked: its change beside
        let hash = app.log.as_ref().unwrap().0[0][0].clone();
        app.pick_branch_row(&format!("c:{hash}"));
        let s = sheet(&app);
        assert!(s.contains(r#""t":"lex.rs""#) && s.contains("+let a = 1;"), "{s}");
        // past the first five, "N more" shows the rest
        app.log.as_mut().unwrap().0 = (0..7).map(|i| [format!("h{i}"), "ann".into(), String::new(), format!("c{i}")]).collect();
        let s = sheet(&app);
        assert!(s.contains(r#""label":"2 more""#) && !s.contains(r#""label":"c6""#), "{s}");
        app.pick_branch_row("c:more");
        let s = sheet(&app);
        assert!(!s.contains("2 more") && s.contains(r#""label":"c6""#), "{s}");
        // alice holds a second task, bob one while he reviews hers
        let mut t = String::new();
        app.hub.add_task("Parser: tabs", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("Docs: the lexer", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(2, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.claim(3, "bob", &mut t)).unwrap();
        let s = sheet(&app);
        assert!(s.contains(r#""detail":"task 1 · Lexer: numbers +1""#) && s.contains(r#""detail":"task 3 · Docs: the lexer""#), "{s}");
        assert!(s.contains(r#""text":"reviews 1""#), "{s}");
        // the seg again closes it
        app.panel = None;
        app.open_branch();
        app.open_branch();
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_compaction_is_a_rule_across_the_stream() {
        let mut app = app();
        app.agent_event(0, crate::agents::AgentEvent::Compacted { auto: true, before: 370_110, after: 0 });
        let e = app.entries.last().unwrap();
        assert_eq!((e.topic.as_str(), e.text.as_str()), ("compacted", "@alice's context was compacted (it was full; 370K tokens before)"));
        let r = app.node(app.entries.len() - 1, false, false).to_json();
        assert_eq!((&r["k"], &r["p"]["label"]), (&serde_json::json!("rule"), &serde_json::json!(e.text)));
        // no count given: none shown
        app.agent_event(0, crate::agents::AgentEvent::Compacted { auto: false, before: 0, after: 0 });
        assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked)");
        let metrics = |app: &App| {
            let mut m = Vec::new();
            app.hub.metrics(&mut m).unwrap();
            m.iter().map(|m| (m.task, m.name.clone(), m.values.clone())).collect::<Vec<_>>()
        };
        // one collab asked for: its numbers on the member's last finished task
        app.agent_event(0, crate::agents::AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000 });
        assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked; 180K → 40K tokens)");
        assert!(metrics(&app).is_empty(), "no finished task: nothing kept");
        app.hub
            .write(|s| {
                s.add_task(1, "t", "alice", None, None)?;
                s.claim(1, "alice", &mut String::new())?;
                s.done(1, "alice", None, None, &mut String::new())
            })
            .unwrap();
        app.agent_event(0, crate::agents::AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000 });
        let kept = [(1, "context after".to_owned(), vec![40_000.0]), (1, "context before".to_owned(), vec![180_000.0])];
        assert_eq!(metrics(&app), kept);
        // one Claude Code did on its own is not collab's to weigh
        app.agent_event(0, crate::agents::AgentEvent::Compacted { auto: true, before: 300_000, after: 50_000 });
        assert_eq!(metrics(&app), kept);
    }

    #[test]
    fn a_tray_card_shows_its_context_as_a_meter_of_its_window() {
        let mut app = app();
        let stats = |app: &App| {
            let card = tray_card(&app.agents[0], "").to_json();
            card["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["role"] == "omp.tray.stats").cloned())
        };
        assert!(stats(&app).is_none());
        // the window unknown yet: the tokens
        app.agents[0].context = 90_000;
        assert_eq!(stats(&app).unwrap()["k"], "text");
        app.agents[0].window = 200_000;
        let m = stats(&app).unwrap();
        assert_eq!((&m["k"], &m["p"]["value"], &m["p"]["label"]), (&serde_json::json!("meter"), &serde_json::json!(0.45), &serde_json::json!("45%")));
        assert_eq!(m["p"]["thresholds"], serde_json::json!({ "warn": 0.7, "bad": 0.9 }));
    }

    #[test]
    fn an_idle_tray_card_says_how_long_its_prompt_cache_stays_warm() {
        use crate::agents::{AgentEvent, Status};
        let mut app = app();
        let card = |app: &App| tray_card(&app.agents[0], "").to_json().to_string();
        let hour = Duration::from_secs(3600);
        // a reply that wrote a 1h cache, then one that only read it
        app.agent_event(0, AgentEvent::Context(150_000, Some(hour)));
        app.agents[0].cache = app.agents[0].cache.map(|(t, d)| (t - Duration::from_secs(600), d));
        app.agent_event(0, AgentEvent::Context(151_000, None));
        assert!(app.agents[0].cache.is_some_and(|(t, d)| t.elapsed() < Duration::from_secs(5) && d == hour));
        // working: not said
        app.agents[0].status = Status::Working;
        assert!(!card(&app).contains("cache"));
        app.agents[0].status = Status::Idle;
        assert!(card(&app).contains("cache warm · 60m left"), "{}", card(&app));
        // near the end
        app.agents[0].cache = Some((Instant::now() - Duration::from_secs(3590), hour));
        assert!(card(&app).contains("cache warm · 1m left"));
        // past it: what the next wake writes again, in warning
        app.agents[0].cache = Some((Instant::now() - Duration::from_secs(3700), hour));
        let c = card(&app);
        assert!(c.contains("cache cold · next wake re-sends ~151k") && c.contains("warning"), "{c}");
    }

    #[test]
    fn a_background_shell_is_a_job_card_in_the_tray() {
        use crate::agents::AgentEvent;
        let mut app = app();
        // past the welcome, which has no tray
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let tray = |app: &App| {
            let view = app.view();
            view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
        };
        let out = std::env::temp_dir().join(format!("collab-job-{}.output", std::process::id()));
        std::fs::write(&out, "Compiling collab\n   Running tests\n50%\r100%\n").unwrap();
        app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into())]));
        let started =
            format!("Command running in background with ID: b1. Output is being written to: {}. You will be notified when it completes.", out.display());
        app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
        let t = tray(&app);
        // a running shell keeps the tray open, its card after the members'
        assert_eq!(t["p"]["quiet"], false);
        let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
        assert_eq!((&card["p"]["ref"], &card["p"]["status"]), (&serde_json::json!("alice/b1"), &serde_json::json!("running")));
        let c = card.to_string();
        for want in [r#""text":"Watch the tests""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"100%""#] {
            assert!(c.contains(want), "{want} missing: {c}");
        }
        // its closer look: the last lines it wrote, a progress bar at its latest
        app.peek = Some("alice/b1".into());
        let t = tray(&app);
        let peek = t["c"].as_array().unwrap().last().unwrap();
        assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice/b1")));
        assert!(peek.to_string().contains(r#""text":"Compiling collab\n   Running tests\n100%""#), "{peek}");
        // its Stop: the request to its member, whose process here is gone
        let stop = &peek["c"][0]["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "stop").expect("Stop");
        assert_eq!(stop["p"]["text"], "Stop", "{stop}");
        app.stop("alice/b1".into());
        assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Watch the tests: not running"));
        // a job gone already: nothing
        let n = app.entries.len();
        app.stop("alice/b9".into());
        assert_eq!(app.entries.len(), n);
        // Claude Code refusing it: said, not left at "stopping"
        app.agent_event(0, AgentEvent::StopRefused("No task found with ID: b1".into()));
        assert!(app.entries.last().unwrap().text.contains("@alice could not stop a background task: No task found with ID: b1"));
        // a list that changes keeps the start; an ended shell's card goes
        let since = app.agents[0].jobs[0].since;
        app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into()), ("b2".into(), "Serve".into())]));
        assert_eq!((app.agents[0].jobs[0].since, app.agents[0].jobs.len()), (since, 2));
        app.agent_event(0, AgentEvent::Jobs(Vec::new()));
        let t = tray(&app);
        assert!(!t.to_string().contains(r#""item":"job""#));
        assert_eq!(t["p"]["quiet"], true);
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn a_background_subagent_is_a_job_card_in_the_tray() {
        use crate::agents::AgentEvent;
        let mut app = app();
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let tray = |app: &App| {
            let view = app.view();
            view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
        };
        let card = |app: &App| tray(app)["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").cloned();
        // one in the foreground has no card: its member's card says it works
        let input = serde_json::json!({ "description": "Look", "subagent_type": "Explore" });
        app.agent_event(0, AgentEvent::ToolUse { id: "f1".into(), name: "Agent".into(), input });
        assert!(card(&app).is_none());
        app.agent_event(0, AgentEvent::ToolResult { id: "f1".into(), is_error: false, text: "found it".into() });
        // one sent to the background is a card from its launch to its report
        let input = serde_json::json!({ "description": "Review the branch", "subagent_type": "general-purpose", "run_in_background": true });
        app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "Async agent launched successfully.".into() });
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading tui.rs".into(), last: "Read".into(), calls: 3 });
        let t = tray(&app);
        assert_eq!(t["p"]["quiet"], false);
        let c = card(&app).expect("the subagent's card");
        assert_eq!(
            (&c["p"]["ref"], &c["p"]["status"], &c["p"]["look"]),
            (&serde_json::json!("alice/t1"), &serde_json::json!("running"), &serde_json::json!(false))
        );
        let s = c.to_string();
        for want in [r#""text":"Review the branch""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"Reading tui.rs · Read · 3 tool calls""#] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // a click opens its member
        app.open("alice/t1");
        assert!(matches!(app.panel, Some((Panel::Member(0), _))));
        // its report ends the card
        app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "Fine.".into() });
        assert!(card(&app).is_none());
        assert_eq!(tray(&app)["p"]["quiet"], true);
    }

    #[test]
    fn a_command_of_several_lines_shows_whole_in_its_card() {
        use crate::agents::AgentEvent;
        let mut app = app();
        let commit = "git commit -m \"$(cat <<'EOF'\nIndex: one read\nEOF\n)\"";
        app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({ "command": commit }) });
        app.agent_event(0, AgentEvent::ToolUse { id: "y".into(), name: "Bash".into(), input: serde_json::json!({ "command": "git log -1" }) });
        let n = app.entries.len();
        // the head has it as one line, the heredoc's first line in its place;
        // the card's body the whole of it
        assert_eq!(tool_line(&app.entries[n - 2].text).target, "git commit -m \"Index: one read\"");
        let cmd = command_node(&app.entries[n - 2]).expect("its command").to_json();
        assert_eq!((&cmd["k"], &cmd["p"]["text"], &cmd["p"]["lang"]), (&serde_json::json!("code"), &serde_json::json!(commit), &serde_json::json!("bash")));
        // one line: the head says it all
        assert!(command_node(&app.entries[n - 1]).is_none());
    }

    #[test]
    fn a_shell_waiting_on_a_ci_run_shows_its_jobs() {
        use crate::agents::AgentEvent;
        use crate::tui::ci::{Job as CiJob, State};
        let mut app = app();
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let tray = |app: &App| {
            let view = app.view();
            view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
        };
        let wait = "until [ \"$(gh run view 5 -R o/r --json status -q .status)\" = completed ]; do sleep 30; done";
        app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": wait, "run_in_background": true}) });
        app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Wait for the run".into())]));
        let started = "Command running in background with ID: b1. Output is being written to: /nonexistent/b1.output.".to_owned();
        app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
        // collab reads the run itself; until gh answers, the card is as before
        assert!(app.watched.contains_key("alice/b1"));
        let job = |name: &str, state, why: &str| CiJob { name: name.into(), state, took: String::new(), link: String::new(), why: why.into() };
        let jobs = vec![job("build (linux)", State::Pass, ""), job("build (macos)", State::Running, ""), job("test", State::Fail, "Run cargo test")];
        let args = vec!["run".to_owned(), "view".to_owned(), "5".to_owned(), "-R".to_owned(), "o/r".to_owned()];
        app.handle(super::super::Ev::Run("alice/b1".into(), args.clone(), Some(jobs)));
        let t = tray(&app);
        let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
        assert!(card.to_string().contains(r#""text":"1 failed · 1 running · 1 passed""#), "{card}");
        // its closer look: each job and its state, in a tail that scrolls
        app.peek = Some("alice/b1".into());
        let t = tray(&app);
        let peek = t["c"].as_array().unwrap().last().unwrap();
        let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its tail");
        let p = tail.to_string();
        for want in ["build (linux)", "build (macos)", "Run cargo test"] {
            assert!(p.contains(want), "{want} missing: {p}");
        }
        // the shell ended: the next read forgets the run
        app.agent_event(0, AgentEvent::Jobs(Vec::new()));
        app.handle(super::super::Ev::Run("alice/b1".into(), args, None));
        assert!(!app.watched.contains_key("alice/b1"));
    }

    #[test]
    fn the_members_are_tern_tray_over_the_composer() {
        use crate::agents::AgentEvent;
        let mut app = app();
        // past the welcome, which has no tray
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let tray = |app: &App| {
            let view = app.view();
            let dock = view.regions()[1].unwrap().child_nodes().to_vec();
            let at = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).expect("the tray");
            // right after the status row it rides under, the composer next
            assert_eq!(dock[at - 1].props()["role"], "omp.hud.activity");
            assert_eq!(dock[at + 1].props()["role"], "omp.editor");
            dock[at].clone()
        };
        let idle = tray(&app);
        assert_eq!(idle.props()["quiet"], true);
        assert_eq!(idle.child_nodes()[0].props()["status"], "queued");
        app.agents[0].status = crate::agents::Status::Working;
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo build --release" }) });
        let working = tray(&app);
        assert_eq!(working.props()["quiet"], false);
        // omp's activity row over it: a spinner, the turn's time, what each does
        let row = |app: &App| {
            let view = app.view();
            view.regions()[1]
                .unwrap()
                .child_nodes()
                .iter()
                .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity")))
                .unwrap()
                .to_json()
                .to_string()
        };
        let r = row(&app);
        for want in [r#""role":"omp.working""#, r#""k":"spinner""#, r#""k":"elapsed""#, "@alice Bash cargo build --release"] {
            assert!(r.contains(want), "{want} missing: {r}");
        }
        // once tern holds the spinner's svg, the spinner is the bloom in pixels, lit from the centre out (semih #4928 #4936)
        app.spin = Some("spin-blob".into());
        let r = row(&app);
        assert!(r.contains(r#""role":"collab.spin""#) && r.contains("spin-blob") && !r.contains(r#""k":"spinner""#), "{r}");
        // round, and a pixel goes out completely (semih #4985)
        assert!(SHEET.contains("\n[data-role='collab.spin'] rect { animation: collab-pix 1.6s steps(1, end) infinite;"));
        assert!(SHEET.contains("\n[data-role='collab.spin'] rect:nth-child(16) { animation-delay: -0.85s; }"));
        assert!(SHEET.contains("@keyframes collab-pix { 0% { opacity: 1; } 55%, 100% { opacity: 0; } }"));
        assert_eq!(SPIN.matches("<rect ").count(), 16);
        app.spin = None;
        // on one line, a command's own line ends too
        let doing = app.agents[0].doing.replace("Bash cd x\ncargo test".into());
        assert!(row(&app).contains("@alice Bash cd x cargo test"));
        app.agents[0].doing = doing;
        let card = &working.child_nodes()[0];
        let p = serde_json::to_string(&card.to_json()).unwrap();
        for want in [r#""ref":"alice""#, r#""status":"running""#, r#""text":"@alice""#, "cargo build", r#""id":"tray.stop=alice""#, r#""k":"elapsed""#] {
            assert!(p.contains(want), "{want} missing: {p}");
        }
        // a click on the card: its closer look inside the tray, its calls timed
        assert!(card.props().get("look").is_none());
        app.peek = Some("alice".into());
        let t = tray(&app);
        assert_eq!(t.props()["peek"], "alice");
        let peek = t.child_nodes().last().unwrap().to_json();
        assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice")));
        let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its calls");
        assert_eq!((&tail["c"][0]["p"]["state"], &tail["c"][0]["c"][1]["p"]["text"]), (&serde_json::json!("run"), &serde_json::json!("cargo build --release")));
        let p = peek.to_string();
        assert!(p.contains(r#""text":"Stop turn""#) && p.contains(r#""text":"Open""#) && p.contains(r#""text":"Steer""#), "{p}");
        // what it has cost so far, in a line under its head (poll 11)
        (app.agents[0].context, app.agents[0].window) = (150_000, 200_000);
        app.branches.insert("alice".into(), (2, 0));
        let calls = app.entries.iter().filter(|e| e.agent == Some(0) && matches!(e.kind, Kind::Tool(_))).count();
        let peek = tray(&app).child_nodes().last().unwrap().to_json();
        let facts = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "facts").expect("its facts");
        let text = format!("150K of 200K tokens · {calls} tool call{} · collab/alice 2 ahead", if calls == 1 { "" } else { "s" });
        // dim as a span: tern draws no text's tone there
        assert_eq!(facts["p"]["spans"], serde_json::json!([{ "t": text, "s": "dim" }]));
        // the calls scroll in tern's fixed height rather than clip
        assert!(SHEET.contains("[data-role='omp.tray.tail'] { flex: 1 1 auto; min-height: 0; overflow-y: auto; }"));
        // the task pill over it flush with its right edge
        assert!(SHEET.contains(".sf-row[data-role='omp.hud.activity'] > [data-role='omp.hud.todo'] { margin-right: 0; }"));
        app.peek = None;
        assert!(tray(&app).props().get("peek").is_none());
        // the status bar holds no member: the tray has them
        let view = app.view();
        let bar = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json().to_string();
        assert!(!bar.contains("alice"), "{bar}");
        // a click opens the member's sheet at the right: its row, then
        // its stream following the newest; another click closes it
        app.open("alice");
        assert!(app.panel == Some((Panel::Member(0), 0)));
        let view = app.view();
        let sheet = &view.regions()[2].expect("the layer").child_nodes()[0];
        assert_eq!((&sheet.props()["side"], &sheet.props()["head"]), (&serde_json::json!("right"), &serde_json::json!("@alice")));
        let rows = sheet.child_nodes();
        assert_eq!((rows[0].kind(), rows[1].kind(), &rows[1].props()["stick"]), ("agent", "scroll", &serde_json::json!("end")));
        assert!(serde_json::to_string(&rows[1].to_json()).unwrap().contains("cargo build"));
        assert!(app.filter == Filter::All);
        app.open("alice");
        assert!(app.panel.is_none());
        // the card names the task the member holds, not one it reviews, on one line
        let board = "task 97 (@bob, in review by @alice) [part of 72] Tern: the toast\ntask 98 (@alice) [part of 72] Tern: the tape";
        let card = serde_json::to_string(&tray_card(&app.agents[0], board).to_json()).unwrap();
        assert!(card.contains(r#""text":"98 · Tern: the tape""#) && !card.contains("97"), "{card}");
        assert!(card.contains(r#""wrap":"none""#), "{card}");
        // a task over its budget says what it cost, the card in warning tone
        app.agents[0].over = vec![(98, 4.5)];
        let card = serde_json::to_string(&tray_card(&app.agents[0], board).to_json()).unwrap();
        assert!(card.contains(r#""text":"98 · $4.50 over budget · Tern: the tape""#) && card.contains(r#""tone":"warning""#), "{card}");
        app.agents[0].over.clear();
        // the Tape: a lane per member, a span per call, open while it runs
        app.tape = true;
        let tape = |app: &App| {
            let view = app.view();
            let layer = view.regions()[2].expect("the layer").to_json();
            let o = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().expect("the tape");
            assert_eq!((&o["p"]["size"], &o["p"]["modal"]), (&serde_json::json!("full"), &serde_json::json!(true)));
            o["c"][0].clone()
        };
        let t = tape(&app);
        assert_eq!(t["p"]["role"], "omp.tape");
        let lane = &t["c"][0];
        assert_eq!((&lane["p"]["ref"], &lane["p"]["status"]), (&serde_json::json!("alice"), &serde_json::json!("running")));
        let span = &lane["c"][0]["p"];
        assert!(
            span["state"] == "run" && span.get("t1").is_none() && span["label"].as_str().unwrap().contains("cargo build") && span["tool"] == "bash",
            "{span}"
        );
        assert!(t["p"]["start"].as_u64().unwrap() <= span["t0"].as_u64().unwrap());
        app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: true, text: "error".into() });
        let span = tape(&app)["c"][0]["c"][0]["p"].clone();
        assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
        // a permission it waits on is a span too, open until answered; its
        // spend is the lane's meta
        assert!(tape(&app)["c"][0]["p"].get("meta").is_none());
        let ix = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash git push".into(), String::new());
        app.agents[0].on_turn_end(1.2, 0);
        let lane = tape(&app)["c"][0].clone();
        let span = lane["c"][1]["p"].clone();
        assert!(span["state"] == "run" && span.get("t1").is_none() && span["label"] == "asks: Bash git push" && span["tool"] == "ask", "{span}");
        assert_eq!(lane["p"]["meta"], "$1.20");
        app.settle(ix, AskState::Denied);
        let span = tape(&app)["c"][0]["c"][1]["p"].clone();
        assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
    }

    #[test]
    fn a_task_is_a_lane_of_its_stages_on_the_tape() {
        let n = |kind: &str, body: &str, at: i64| (kind.to_owned(), body.to_owned(), at, crate::hub::About::default());
        // a notice that says whose and which task it is: those, not its text
        let about =
            |kind: &str, body: &str, at: i64, who: &str, step: Option<&str>| (kind.to_owned(), body.to_owned(), at, crate::hub::About::of(who, Some(13), step));
        let flow = [
            n("claim", "@ann claimed task 7: Lexer", 10),
            n("done", "@ann finished task 7 at abc (x); @bob reviews it once its check passes", 20),
            n("check", "✓ task 7's check passed at abc in 0m10s: @bob reviews it", 30),
            n("review", "@bob sent back task 7 by @ann (Lexer): a.rs:1", 40),
            n("done", "@ann finished task 7 at abd (y); @bob reviews it once its check passes", 50),
            n("review", "@collab sent back task 7 by @ann (Lexer): its check failed at abd", 60),
            n("done", "@ann finished task 7 at abe (z); @bob reviews it once its check passes", 70),
            n("check", "✓ task 7's check passed at abe in 0m10s: @bob reviews it", 80),
            n("review", "@bob approved task 7 by @ann (Lexer): ok", 90),
            n("claim", "@bob claimed task 8: Parser", 95),
            n("merge", "merged collab/bob into master (a..b): 1 file changed", 97),
            n("merge", "merged collab/ann into master (a..c): 1 file changed", 100),
            n("check", "✓ task 6's check passed at f00 in 0m09s: its approval carries over the rebase, @bob can call ready", 98),
            // alone: approved as it is, its check no stage of its own
            n("done", "@ann finished task 9 at f01 (w)", 99),
            n("check", "✓ task 9's check passed at f01 in 0m09s", 99),
            // a note that says "reviews it" is the member's, not collab's
            n("done", "@ann finished task 10 at f02 (as @bob reviews it; so ann waits)\n- accept: x (y); @z reviews it", 99),
            n("done", "@ann finished task 11 at f03; @bob reviews it: look at the change, then call review with task 11", 99),
            // done again with no note: its since clause holds a "; " of its own
            n(
                "done",
                "@ann finished task 12 at f04; @bob reviews it once its check passes (it was approved at f01; only what changed since: git range-diff)",
                99,
            ),
            about("claim", "@ann claimed task 1: x", 101, "cy", None),
            about("done", "@ann finished task 1 at f05 (x)", 102, "cy", Some("done.check")),
            about("check", "✓ task 1's check passed: @bob reviews it", 103, "cy", Some("check.alone")),
            about("merge", "@ann collab/ann does not fast-forward master", 104, "cy", Some("merge.fail")),
            about("merge", "merged collab/ann into master (a..d): 1 file changed", 105, "cy", Some("merge.ok")),
        ];
        let lanes = task_lanes(&flow);
        fn s(l: &TaskLane) -> Vec<(&str, i64, Option<i64>, bool)> {
            l.stages.iter().map(|(label, t0, t1, err)| (label.as_str(), *t0, *t1, *err)).collect()
        }
        assert_eq!(
            s(&lanes[0]),
            [
                ("@ann works on it", 10, Some(20), false),
                ("check", 20, Some(30), false),
                ("@bob sent it back", 30, Some(40), true),
                ("@ann fixes it", 40, Some(50), false),
                ("check failed", 50, Some(60), true),
                ("@ann fixes it", 60, Some(70), false),
                ("check", 70, Some(80), false),
                ("@bob approved it", 80, Some(90), false),
                ("merged", 90, Some(100), false),
            ]
        );
        assert!(lanes[0].merged && lanes[0].owner == "ann");
        // bob's merge brings none of his: task 8 is still at work
        assert_eq!((s(&lanes[1]), lanes[1].merged), (vec![("@bob works on it", 95, None, false)], false));
        // a lane whose claim is older than the notices: no owner, a rebase's
        // check leaves it waiting for its merge
        assert_eq!((lanes[2].id, lanes[2].owner.as_str(), s(&lanes[2])), (6, "", vec![("waits for merge", 98, None, false)]));
        assert_eq!((lanes[3].id, s(&lanes[3])), (9, vec![("waits for merge", 99, None, false)]));
        assert_eq!((lanes[4].id, s(&lanes[4])), (10, vec![("waits for merge", 99, None, false)]));
        assert_eq!((lanes[5].id, s(&lanes[5])), (11, vec![("review", 99, None, false)]));
        assert_eq!((lanes[6].id, s(&lanes[6])), (12, vec![("check", 99, None, false)]));
        assert_eq!(
            (lanes[7].id, lanes[7].owner.as_str(), s(&lanes[7]), lanes[7].merged),
            (13, "cy", vec![("@cy works on it", 101, Some(102), false), ("check", 102, Some(103), false), ("merged", 103, Some(105), false)], true)
        );

        // on the Tape, under the members: its spans, its owner and title
        let mut app = app();
        // the stream begins before the notices: what ended before it is not drawn
        app.info("collab for the project".into());
        std::thread::sleep(Duration::from_millis(5));
        app.hub.post("collab", "claim", "@alice claimed task 3: Lexer: numbers").unwrap();
        app.titles.insert(3, "Lexer: numbers".into());
        app.hub.post("collab", "done", "@alice finished task 3 at abc (x); @bob reviews it: look at the change, then call review with task 3").unwrap();
        app.hub.post("collab", "drop", "@alice dropped task 2 (Old): not needed").unwrap();
        app.tape = true;
        let layer = app.view().regions()[2].expect("the layer").to_json();
        let t = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().unwrap()["c"][0].clone();
        let lane = t["c"].as_array().unwrap().iter().find(|l| l["p"]["ref"] == "task 3").cloned().expect("task 3's lane");
        assert_eq!(
            (&lane["p"]["kind"], &lane["p"]["status"], &lane["p"]["meta"]),
            (&serde_json::json!("job"), &serde_json::json!("running"), &serde_json::json!("@alice · Lexer: numbers"))
        );
        let spans: Vec<_> =
            lane["c"].as_array().unwrap().iter().map(|s| (s["p"]["label"].clone(), s["p"]["state"].clone(), s["p"].get("t1").is_some())).collect();
        assert_eq!(
            spans,
            [(serde_json::json!("@alice works on it"), serde_json::json!("ok"), true), (serde_json::json!("review"), serde_json::json!("run"), false)]
        );
        // a drop with no stage open: its lane is stopped, with nothing on it
        // since the stream began
        assert!(t["c"].as_array().unwrap().iter().all(|l| l["p"]["ref"] != "task 2"));
    }

    #[test]
    fn a_narrowed_stream_says_so_in_the_status_bar() {
        let mut app = app();
        let seg = |app: &App| {
            let view = app.view();
            let bar = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
            bar["c"].as_array().and_then(|c| c.iter().find(|s| s["p"]["key"] == "filter")).map(|s| {
                // its tone shows on its icon; a narrow bar drops it last
                assert_eq!((s["p"]["icon"].clone(), s["p"]["priority"].clone()), (serde_json::json!("funnel-x"), serde_json::json!(2)));
                s["p"]["text"].clone()
            })
        };
        assert_eq!(seg(&app), None);
        app.filter = Filter::Agent(0);
        assert_eq!(seg(&app), Some(serde_json::json!("@alice only · click for all")));
        app.filter = Filter::Group;
        assert_eq!(seg(&app), Some(serde_json::json!("group only · click for all")));
    }

    #[test]
    fn the_composer_has_omps_bar_its_branch_and_send_or_stop() {
        let mut app = app();
        app.head = "master".into();
        let bar = |app: &App| {
            let view = app.view();
            let composer =
                view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap().clone();
            let bar = composer.child_nodes().last().unwrap().to_json();
            assert_eq!(bar["p"]["role"], "omp.composer.bar");
            bar
        };
        let b = bar(&app);
        assert_eq!(
            (b["c"][0]["c"][0]["p"]["text"].clone(), b["c"][0]["c"][0]["p"]["icon"].clone()),
            (serde_json::json!("master"), serde_json::json!("git-branch"))
        );
        assert_eq!(b["c"][1]["p"]["role"], "omp.composer.send");
        // while a member works, Stop takes the send key's place
        app.agents[0].status = crate::agents::Status::Working;
        assert_eq!(bar(&app)["c"][1]["p"]["role"], "omp.composer.stop");
        let dir = std::env::temp_dir().join(format!("collab-head-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(head(&dir), "main");
        std::fs::write(dir.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(head(&dir), "0123456");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn up_and_down_walk_what_the_person_sent() {
        let mut app = app();
        let up = KeyEvent::from(KeyCode::Up);
        let down = KeyEvent::from(KeyCode::Down);
        assert!(!app.recall(&up), "nothing sent yet: the key is the app's");
        for text in ["first", "second", "second"] {
            app.input.set(text.into());
            app.key(KeyEvent::from(KeyCode::Enter));
        }
        app.input.set("a draft".into());
        let walk = |app: &mut App, k: &KeyEvent| {
            assert!(app.recall(k));
            app.input.text().to_owned()
        };
        // the same message twice is one step; the oldest holds
        assert_eq!(walk(&mut app, &up), "second");
        assert_eq!(walk(&mut app, &up), "first");
        assert_eq!(walk(&mut app, &up), "first");
        assert_eq!(walk(&mut app, &down), "second");
        // past the newest, the draft comes back
        assert_eq!(walk(&mut app, &down), "a draft");
        assert!(!app.recall(&down));
        // a recalled message edited is the draft ↓ comes back to
        assert_eq!(walk(&mut app, &up), "second");
        app.input.set("second, edited".into());
        assert_eq!(walk(&mut app, &up), "second");
        assert_eq!(walk(&mut app, &down), "second, edited");
        // a draft of several lines keeps its ↑
        app.input.set("one\ntwo".into());
        assert!(!app.recall(&up));
        // a recalled command opens the / list, but ↑ walks on past it
        app.input.clear();
        app.recall = None;
        app.sent.push("/help".into());
        assert_eq!(walk(&mut app, &up), "/help");
        assert!(!app.list().is_empty());
        assert_eq!(walk(&mut app, &up), "second");
        // typed, not recalled, the list keeps ↑
        app.recall = None;
        app.input.set("/he".into());
        assert!(!app.recall(&up));
    }

    #[test]
    fn pause_holds_what_members_are_sent_until_resume() {
        use crate::agents::{AgentEvent, Status};
        let mut app = app();
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        let paused = |app: &App| {
            let view = app.view();
            let bar = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
            bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "paused").cloned()
        };
        assert!(paused(&app).is_none());
        app.submit("/pause");
        assert!(app.paused);
        // an idle member is sent nothing: it waits
        app.agents[0].status = Status::Idle;
        app.tell(0, 5, "first".into());
        // at work, its turn ends: what it got meanwhile waits too
        app.agents[0].status = Status::Working;
        app.tell(0, 6, "second".into());
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert!(app.agents[0].queue.is_empty());
        let held: Vec<(&str, i64)> = app.held.iter().map(|(n, a, _)| (n.as_str(), *a)).collect();
        assert_eq!(held, [("alice", 5), ("alice", 6)]);
        // the bar says so, and how much waits
        let s = paused(&app).expect("the paused seg");
        assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("Paused · 2 waiting"), &serde_json::json!("warning")));
        // twice says so and changes nothing
        app.submit("/pause");
        assert_eq!(app.held.len(), 2);
        assert!(app.entries.last().unwrap().text.contains("already paused"));
        // /resume sends each what waited, once (queued here: they work)
        app.agents[0].status = Status::Working;
        app.submit("/resume");
        assert!(!app.paused && app.held.is_empty() && paused(&app).is_none());
        let queue: Vec<i64> = app.agents[0].queue.iter().map(|(a, _)| *a).collect();
        assert_eq!(queue, [5, 6]);
        app.submit("/resume");
        assert!(app.entries.last().unwrap().text.contains("not paused"));
        // the Help sheet lists both
        let help = super::keys_panel(String::new(), String::new()).to_json().to_string();
        assert!(help.contains("/pause") && help.contains("/resume"));
    }

    #[test]
    fn ctrl_r_searches_what_the_person_sent() {
        let mut app = app();
        app.sent = vec!["@bob deploy the build".into(), "hi all".into(), "Deploy it\nnow, @maria".into()];
        app.input.set("a draft".into());
        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        app.key(ctrl_r);
        // the line is the query: empty, it lists everything sent, newest first
        assert_eq!(app.input.text(), "");
        assert_eq!(app.list().iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["Deploy it", "hi all", "@bob deploy the build"]);
        assert!(!app.recall(&KeyEvent::from(KeyCode::Up)), "↑ picks in the list, it does not walk");
        // every word must be in it, in any case; a message of lines says how many more
        for c in "deploy @".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        assert_eq!(app.list(), [("Deploy it".to_owned(), "+1 lines".to_owned()), ("@bob deploy the build".to_owned(), String::new())]);
        // each of its words marked on its own, wherever it is, in any case;
        // not tern's filter, which marks the query as one run
        let layer = app.view().regions()[2].expect("the layer").to_json().to_string();
        assert!(layer.contains(r#"[{"t":"@","s":"strong"},{"t":"bob "},{"t":"deploy","s":"strong"},{"t":" the build"}]"#), "{layer}");
        assert!(layer.contains(r#"[{"t":"Deploy","s":"strong"},{"t":" it"}]"#) && !layer.contains(r#""filter""#), "{layer}");
        assert_eq!(marked("abc", &[]).len(), 1);
        // Enter takes the pick whole into the line, unsent
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.input.text(), app.searching.is_none(), app.sent.len()), ("@bob deploy the build", true, 3));
        // nothing found: Enter sends nothing; Esc gives the draft back
        app.input.set("draft two".into());
        app.key(ctrl_r);
        for c in "zzz".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.input.text(), app.sent.len()), ("zzz", 3));
        app.key(KeyEvent::from(KeyCode::Esc));
        assert_eq!((app.input.text(), app.searching.is_none()), ("draft two", true));
    }

    #[test]
    fn a_new_build_stands_out_in_the_status_bar() {
        let mut app = app();
        // past the welcome, which has no inbox seg
        app.entry("semih", None, Kind::Mine, "hi".into(), String::new());
        app.stale = Some("New build: /restart");
        let seg = |app: &App| {
            let view = app.view();
            let bar = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
            bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "restart").cloned().expect("the restart seg")
        };
        // the strip has no band of its own: the screen shows through
        let view = app.view();
        assert_eq!(view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().props()["transparent"], true);
        let s = seg(&app);
        assert_eq!(
            (s["p"]["tone"].clone(), s["p"]["icon"].clone(), s["p"]["text"].clone()),
            (serde_json::json!("success"), serde_json::json!("repeat"), serde_json::json!("New build: /restart"))
        );
        // at the right, apart from the person's inbox at the left
        assert_eq!(s["p"]["side"], "right");
        // in the Keys seg's place
        let bar = app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "status").unwrap().to_json();
        assert!(!bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys"));
        // while it builds it says so, in the same tone
        app.building = true;
        assert_eq!(seg(&app)["p"]["text"], "Building");
    }

    #[test]
    fn a_notice_that_moves_the_work_is_a_card_easy_to_read() {
        let mut app = app();
        let card = |app: &mut App, topic: &str, text: &str| {
            let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
            app.entries[n].topic = topic.into();
            let tone = loud(&app.entries[n]).unwrap();
            serde_json::to_value(Node::from(loud_card(&app.entries[n], tone, None)).to_json()).unwrap()
        };
        // a review: the short head in its color, the title muted, the note plain and folded
        let c = card(
            &mut app,
            "review",
            "@bob approved task 92 by @claude (Tern: the board as a pill (mode hud)): read d3f0312.\nIt is done; its owner marks the branch ready when it is committed and rebased.",
        );
        assert_eq!((c["p"]["head"].clone(), c["p"]["tone"].clone()), (serde_json::json!("@bob approved task 92 by @claude"), serde_json::json!("success")));
        assert_eq!(c["c"][0]["p"]["spans"], serde_json::json!([{"t": "Tern: the board as a pill (mode hud)", "s": "dim"}]));
        assert_eq!(c["c"][1]["p"]["text"], "read d3f0312.");
        // a short note is whole; a long one folds to three lines
        assert!(c["p"]["preview"].is_null());
        let c = card(&mut app, "review", "@bob approved task 93 by @claude (t): one\ntwo\nthree\nfour");
        assert_eq!(c["p"]["preview"]["lines"], 3);
        // a done's receipt is a dim facts line, not the note
        let c = card(&mut app, "done", "@bob finished task 94 (fixed); @claude reviews it\n· 14m · $1.20");
        assert_eq!(c["c"][0]["p"]["text"], "(fixed); @claude reviews it");
        assert_eq!(c["c"][1]["p"]["spans"], serde_json::json!([{"t": "14m · $1.20", "s": "dim"}]));
        // a note's own "→ next" stays the note's
        let c = card(&mut app, "review", "@bob sent back task 95 by @claude (t): the lexer\n→ next: the parser");
        assert_eq!(c["c"][1]["p"]["text"], "the lexer\n→ next: the parser");
        assert!(c["c"][2].is_null());
        // a done notice: what the members are told is cut to who reviews
        let c = card(
            &mut app,
            "done",
            "@bob finished task 90 (7eeec7e: a sheet); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back",
        );
        assert_eq!(c["p"]["head"], "@bob finished task 90");
        assert_eq!(c["c"][0]["p"]["text"], "(7eeec7e: a sheet); @claude reviews it");
        // a title with its own parentheses ends at the one that closes it
        let c = card(
            &mut app,
            "review",
            "@bob approved task 85 by @alice (After a restart every member goes on (semih #700): one holding nothing is woken too): read af3fe4c (it is fine).",
        );
        assert_eq!(c["c"][0]["p"]["spans"][0]["t"], "After a restart every member goes on (semih #700): one holding nothing is woken too");
        assert_eq!(c["c"][1]["p"]["text"], "read af3fe4c (it is fine).");
        // and a note with them stays whole
        let c = card(
            &mut app,
            "done",
            "@claude finished task 89 (after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it: look at the change, then call review with task 89 to approve it or send it back",
        );
        assert_eq!(c["p"]["head"], "@claude finished task 89");
        assert_eq!(c["c"][0]["p"]["text"], "(after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it");
        // a refused merge: the head up to its reason
        let c = card(&mut app, "merge", "@bob collab/bob does not fast-forward master: rebase it");
        assert_eq!(
            (c["p"]["head"].clone(), c["p"]["tone"].clone()),
            (serde_json::json!("@bob collab/bob does not fast-forward master"), serde_json::json!("warning"))
        );
    }

    #[test]
    fn a_done_with_a_shot_shows_it_small_and_open() {
        let mut app = app();
        let n = app.entry("collab", None, Kind::Notice, "@bob finished task 90 (a seg); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back\nshot: /r/.collab/shots/task-90-1.png".into(), String::new());
        app.entries[n].topic = "done".into();
        assert_eq!(shot_of(&app.entries[n]), Some("/r/.collab/shots/task-90-1.png"));
        // a png tern does not hold yet is not drawn
        let c = app.node(n, false, false).to_json();
        assert!(!c.to_string().contains("collab.shot"), "{c}");
        app.shots.insert("/r/.collab/shots/task-90-1.png".into(), Some(("b1".into(), 1200, 700)));
        let c = app.node(n, false, false).to_json();
        // the note without the path, then the picture, which opens whole
        assert_eq!(c["c"][0]["p"]["text"], "(a seg); @claude reviews it");
        let image = &c["c"][1];
        assert_eq!(
            (image["k"].clone(), image["p"]["blob"].clone(), image["p"]["w"].clone()),
            (serde_json::json!("image"), serde_json::json!("b1"), serde_json::json!(1200.0))
        );
        assert_eq!(image["p"]["path"], "/r/.collab/shots/task-90-1.png");
        // and the fold would hide it
        assert_eq!(c["p"]["collapsed"], serde_json::Value::Null);
        assert_eq!(png_size(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x04\xb0\0\0\x02\xbc"), Some((1200, 700)));
        assert_eq!(png_size(b"GIF89a"), None);
    }

    #[test]
    fn tern_keys_reach_the_app_as_its_own() {
        let ctrl_c = Key { ctrl: true, ..Key::named("c") };
        assert_eq!(key_event(&ctrl_c), Some(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        let big_a = Key { shift: true, text: Some("A".into()), ..Key::named("a") };
        assert_eq!(key_event(&big_a).map(|k| k.code), Some(KeyCode::Char('A')));
        assert_eq!(key_event(&Key::named("page_up")).map(|k| k.code), Some(KeyCode::PageUp));
        assert_eq!(key_event(&Key::named("f5")), None);
        assert_eq!(key_event(&Key { meta: true, ..Key::named("t") }), None);
    }

    #[test]
    fn the_stream_is_drawn_as_messages_and_tool_cards() {
        let mut app = app();
        // collab's notices in a row are one block
        for who in ["@carol", "@dan"] {
            let n = app.entry("collab", None, Kind::Notice, format!("{who} joined"), String::new());
            app.entries[n].topic = "join".into();
        }
        app.entry("carol", None, Kind::Post { to_me: false }, "[finding] hello".into(), "hello".into());
        app.entry(
            "alice",
            Some(0),
            Kind::Tool(ToolState::Failed),
            "Bash cargo test · 5.1s → exit 101: error[E0425]".into(),
            "{}\n\n── result ──\nExit code 101\nCompiling\nerror[E0425]".into(),
        );
        app.entry("semih", None, Kind::Mine, "@alice look".into(), String::new());
        app.input.set("hé".into());
        let view = app.view();
        let [Some(main), Some(dock), _] = view.regions() else { panic!("no main or dock") };
        let kinds: Vec<&str> = main.child_nodes().iter().map(|n| n.kind()).collect();
        assert_eq!(kinds[kinds.len() - 3..], ["message", "tool", "message"]);
        // a message carries its author's avatar, colored from the name
        let carol = main.child_nodes()[kinds.len() - 3].child_nodes();
        assert_eq!((carol[0].kind(), &carol[0].props()["seed"]), ("avatar", &serde_json::json!("carol")));
        // its kind goes by the time, out of the text
        assert!(main.child_nodes()[kinds.len() - 3].props()["time"].as_str().unwrap().ends_with(" · finding"));
        assert_eq!(carol[1].props()["text"], "hello");
        // a line each on one rail, as omp's steps
        let rail = &main.child_nodes()[kinds.len() - 4];
        assert_eq!((rail.kind(), &rail.props()["variant"], &rail.props()["key"]), ("trace", &serde_json::json!("rail"), &serde_json::json!(0)));
        assert_eq!(rail.props()["lines"], serde_json::json!([{"id": "0", "title": "@carol, @dan joined"}]));
        // one that went wrong stays a card, in its color, between rails
        let n = app.entry("collab", None, Kind::Notice, "@bob sent back task 1 by @carol (Docs: the flow (semih #1)): a finding".into(), String::new());
        app.entries[n].topic = "review".into();
        let n = app.entry("collab", None, Kind::Notice, "@dan left".into(), String::new());
        app.entries[n].topic = "leave".into();
        let view = app.view();
        let tail: Vec<String> = view.regions()[0].unwrap().child_nodes().iter().rev().take(2).map(|n| serde_json::to_string(&n.to_json()).unwrap()).collect();
        assert!(tail[1].contains("sent back") && tail[1].contains(r#""warning""#), "{}", tail[1]);
        assert!(tail[0].contains(r#""k":"trace""#) && tail[0].contains("@dan left"), "{}", tail[0]);
        // and it is a toast too, its head with the task's title under it
        let toast = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
        let p = toast.props();
        assert_eq!(
            (&p["text"], &p["sub"], &p["tone"]),
            (&serde_json::json!("@bob sent back task 1 by @carol"), &serde_json::json!("Docs: the flow (semih #1)"), &serde_json::json!("error"))
        );
        // every message can be copied; the latest reply keeps the button up
        let messages: Vec<&Node<Msg>> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").collect();
        assert!(messages.iter().all(|m| m.props()["actions"][0]["act"] == "copy"));
        assert_eq!(messages.iter().filter(|m| m.props().get("reveal").is_some_and(|r| r == "always")).count(), 1);
        // green is only for what went through
        for (topic, text, want) in [
            ("merge", "merged collab/bob into master (a..b): 1 file changed", "success"),
            ("merge", "@bob collab/bob does not fast-forward master: rebase it", "warning"),
            ("review", "@bob approved task 1 by @carol", "success"),
            ("review", "@alex cannot review task 1 by @carol; @bob reviews it", "info"),
        ] {
            let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
            app.entries[n].topic = topic.into();
            assert_eq!(loud(&app.entries[n]).map(|t| serde_json::to_value(t).unwrap()), Some(serde_json::json!(want)), "{text}");
        }
        let tool = &main.child_nodes()[kinds.len() - 2];
        assert_eq!(tool.props()["status"], "error");
        assert_eq!(tool.props()["target"], "cargo test");
        assert_eq!(tool.props()["targetKind"], "command");
        assert_eq!(tool.props()["name"], "bash");
        // the time is tern's timer, not text
        assert_eq!(tool.props()["meta"], serde_json::json!(["@alice"]));
        // the exit code is tern's chip; the output folds under the card, a
        // failure's last lines showing
        assert_eq!(tool.props()["exit"], 101);
        // the error is in those lines, not said again in the head
        assert!(tool.props().get("note").is_none());
        // an older one, its output no longer held, still says it
        assert_eq!(tool_card("alice", "Bash cargo test → exit 101: error[E0425]", "error", 0, true).props()["note"], "error[E0425]");
        assert_eq!((tool.props()["collapsed"].clone(), tool.props()["preview"]["tail"].clone()), (serde_json::json!(true), serde_json::json!(3)));
        assert_eq!(tool.child_nodes()[0].props()["text"], "Compiling\nerror[E0425]");
        assert_eq!(main.child_nodes()[kinds.len() - 1].props()["side"], "end");
        // the person's own message has no face
        assert!(main.child_nodes()[kinds.len() - 1].child_nodes().iter().all(|n| n.kind() != "avatar"));
        // the composer is a col in omp's editor role (its box), the editor in it
        let line = dock.child_nodes().iter().find(|n| n.props()["role"] == "omp.editor").expect("composer");
        let ed = line.child_nodes().iter().find(|n| n.kind() == "editor").expect("editor");
        assert_eq!(ed.props()["text"], "hé");
        assert_eq!(ed.props()["cursor"], 2);
        // the task panel and the picked item of the / list show over the stream
        app.panel = Some((Panel::Tasks, 0));
        app.input.set("/".into());
        app.pick = 1;
        let view = app.view();
        let dock = view.regions()[1].unwrap();
        let kinds: Vec<&str> = dock.child_nodes().iter().map(|n| n.kind()).collect();
        assert_eq!(kinds, ["toast", "row", "col", "col", "status"]);
        // the panel is a sheet at the right that a click outside closes
        let layer = view.regions()[2].expect("the layer");
        let sheet = &layer.child_nodes()[0];
        assert_eq!(
            (sheet.kind(), &sheet.props()["side"], &sheet.props()["actions"]["outside"]),
            ("overlay", &serde_json::json!("right"), &serde_json::json!("close"))
        );
        // the list rises from the composer's caret, over the stream, not in the dock
        let ac = &layer.child_nodes()[1];
        assert_eq!((ac.kind(), &ac.props()["anchor"]), ("overlay", &serde_json::json!({"caret": EDITOR})));
        let list = &ac.child_nodes()[0].child_nodes()[0];
        assert_eq!(list.props()["selected"], format!("{LIST}.1"));
        assert!(list.props()["max"].is_object());
        // the members card says what each holds
        let mut t = String::new();
        app.hub.add_task("Docs: the merge flow", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("Docs: the panel", "semih", Some(1), &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("Docs: the poll", "semih", Some(1), &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("Fix the build", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("Docs: the tray", "semih", Some(1), &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.drop_task(2, "semih", "not needed", &mut t)).unwrap();
        app.hub.add_task("Fix the docs", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(3, "alice", &mut t)).unwrap();
        // the board as a checklist: a task with parts is a phase, a part
        // that left the board still counts in its ring; newest first
        // throughout, whatever their state
        app.panel = Some((Panel::Tasks, 0));
        let view = app.view();
        let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
        assert_eq!(list["phases"][0]["title"], "task 1 · open · Docs: the merge flow");
        let items: Vec<(&str, &str)> =
            list["phases"][0]["items"].as_array().unwrap().iter().map(|i| (i["text"].as_str().unwrap(), i["status"].as_str().unwrap())).collect();
        assert_eq!(items, [("5 · Docs: the tray", "pending"), ("3 · Docs: the poll", "active"), ("2 · Docs: the panel", "dropped")]);
        assert_eq!(list["phases"][1]["title"], "other tasks");
        assert_eq!(
            (&list["phases"][1]["items"][0]["text"], &list["phases"][1]["items"][1]["text"]),
            (&serde_json::json!("6 · Fix the docs"), &serde_json::json!("4 · Fix the build"))
        );
        // a task's measurements in its note, first to last, once their
        // notice comes: no board line changed (poll 11)
        for (task, name, value, unit) in [(3, "q6", 12.5, Some("ms")), (3, "q6", 9.0, Some("ms")), (3, "q6", 7.25, Some("ms")), (6, "rows", 40.0, None)] {
            app.hub.write(|s| s.add_metric(task, "alice", name, value, unit, None, None)).unwrap();
        }
        app.posted(crate::hub::Posted {
            id: 90,
            author: crate::hub::SYSTEM.into(),
            kind: "metric".into(),
            body: "@alice measured task 3".into(),
            mentions: vec![],
            about: Default::default(),
        });
        let view = app.view();
        let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
        assert_eq!(list["phases"][0]["items"][1]["note"], "@alice · q6 12.5 → 7.25 ms (3)");
        assert_eq!(list["phases"][1]["items"][0]["note"], "rows 40");
        // a done card charts each measurement its task has more than one of
        let n = app.entry("collab", None, Kind::Notice, "@alice finished task 3 (faster); @bob reviews it".into(), String::new());
        app.entries[n].topic = "done".into();
        let card = app.node(n, false, false).to_json();
        let chart = card.to_string();
        assert!(chart.contains(r#""kind":"line""#) && chart.contains(r#""summary":"q6 12.5 → 7.25 ms (3)""#) && chart.contains(r#""unit":"ms""#), "{chart}");
        assert!(chart.contains(r#"{"value":12.5},{"value":9.0},{"value":7.25}"#), "{chart}");
        // ones measured since, once their notice comes, are read again
        for v in [3.0, 2.0] {
            app.hub.write(|s| s.add_metric(9, "alice", "size", v, Some("MB"), None, None)).unwrap();
        }
        app.posted(crate::hub::Posted {
            id: 91,
            author: crate::hub::SYSTEM.into(),
            kind: "metric".into(),
            body: "@alice measured task 9".into(),
            mentions: vec![],
            about: Default::default(),
        });
        let later = app.entry("collab", None, Kind::Notice, "@alice finished task 9 (smaller); @bob reviews it".into(), String::new());
        app.entries[later].topic = "done".into();
        assert!(app.node(later, false, false).to_json().to_string().contains(r#"{"value":3.0},{"value":2.0}"#));
        // one measured once draws no chart
        let one = app.entry("collab", None, Kind::Notice, "@alice finished task 6 (rows); @bob reviews it".into(), String::new());
        app.entries[one].topic = "done".into();
        assert!(!app.node(one, false, false).to_json().to_string().contains(r#""kind":"line""#));
        // closed, the board is a pill over the composer, from the same phases
        app.panel = None;
        let view = app.view();
        let dock: Vec<&Node<Msg>> = view.regions()[1].unwrap().child_nodes().iter().collect();
        // at the right of omp's activity row, over the tray and the composer
        let hud = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity"))).expect("the activity row");
        assert!(hud < dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap());
        let pill = dock[hud].child_nodes().last().expect("the pill");
        assert_eq!((pill.kind(), &pill.props()["mode"], &pill.props()["role"]), ("checklist", &serde_json::json!("hud"), &serde_json::json!("omp.hud.todo")));
        assert_eq!(pill.props()["phases"], list["phases"]);
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.panel = Some((Panel::Members, 0));
        let view = app.view();
        let card = &view.regions()[2].unwrap().child_nodes()[0];
        assert_eq!((card.kind(), &card.props()["title"]), ("picker", &serde_json::json!("Members")));
        // the picked member, the first, is a tern agent row in the preview: state, the task it holds, the tool it runs, its stats
        app.agents[0].status = crate::agents::Status::Working;
        app.agents[0].since = Some(Instant::now());
        app.agents[0].doing = Some("Bash cargo test".into());
        (app.agents[0].context, app.agents[0].window) = (50_000, 200_000);
        // a branch even with the main checkout says so too, as the ratatui panel
        app.branches.insert("alice".into(), (0, 0));
        let view = app.view();
        let preview = &view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0];
        let alice = &preview.child_nodes()[1];
        assert_eq!(alice.kind(), "agent");
        let p = serde_json::to_string(alice.props()).unwrap();
        for want in [
            r#""name":"@alice""#,
            r#""status":"running""#,
            r#""task":"task 1 (@alice) Docs: the merge flow""#,
            r#""context":0.25"#,
            r#""tool":{"name":"bash","intent":"cargo test"}"#,
        ] {
            assert!(p.contains(want), "{want} missing: {p}");
        }
        let row = alice.to_json().to_string();
        assert!(row.contains(r#"{"t":"50K of 200K tokens · collab/alice even with the main checkout","s":"dim"}"#), "{row}");
        // its other task under it, dim too
        assert!(row.contains(r#"{"t":"task 3 ⊂ 1 (@alice) Docs: the poll","s":"dim"}"#), "{row}");
        // as omp's model selector (semih #4779): the members in the rail,
        // the picked one's models as rows, the one it runs on checked; its
        // effort over its row: its glyph and name, then the levels by name,
        // default then low .. max, its own lit (semih #6052)
        let effort = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].child_nodes()[0].child_nodes()[0].to_json().to_string();
        let s = effort(&app);
        assert!(s.contains("Effort · ") && s.contains("default, Claude Code's own") && !s.contains(r#""kind":"effort""#), "{s}");
        // the levels as small joined buttons (semih #6062), each with its
        // role for its color, the member's pressed (semih #6070)
        let levels = |app: &App| {
            let pick = app.view().regions()[2].unwrap().child_nodes()[0].child_nodes()[0].child_nodes()[0].child_nodes()[1].clone();
            pick.child_nodes().iter().map(|b| b.to_json()).collect::<Vec<_>>()
        };
        let lit = |app: &App| levels(app).into_iter().filter(|b| b.to_string().contains(r#""on":true"#)).map(|b| b.to_string()).collect::<Vec<_>>();
        let all = levels(&app);
        for (b, e) in all.iter().zip(["default", "low", "medium", "high", "xhigh", "max"]) {
            let b = b.to_string();
            assert!(b.contains(&format!(r#""text":"{e}""#)) && b.contains(&format!(r#""collab.effort.{e}""#)), "{b}");
        }
        assert_eq!(all.len(), 6);
        assert!(matches!(&lit(&app)[..], [b] if b.contains(r#""text":"default""#)), "{:?}", lit(&app));
        assert!(s.contains(r#""size":"sm""#) && !s.contains("slider"), "{s}");
        app.agents[0].effort = Some("high".into());
        let s = effort(&app);
        assert!(s.contains(r#""level":"high""#) && s.contains(r#""t":"high""#), "{s}");
        assert!(matches!(&lit(&app)[..], [b] if b.contains(r#""text":"high""#)), "{:?}", lit(&app));
        let props = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].props().clone();
        let p = props(&app);
        let rail: Vec<_> = p["scopes"].as_array().unwrap().iter().map(|s| s["label"].as_str().unwrap().to_owned()).collect();
        assert_eq!(rail, app.agents.iter().map(|a| format!("@{}", a.name)).collect::<Vec<_>>());
        assert_eq!((&p["scope"], &p["current"], &p["selected"]), (&serde_json::json!("alice"), &serde_json::json!(["default"]), &serde_json::json!("default")));
        let models: Vec<_> = p["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(models, crate::tui::MODELS);
        assert!(p.get("strip").is_none(), "{p:?}");
        // a member picked in the rail that is gone: the first again
        app.agents[0].model = Some("opus".into());
        app.crew = Some("gone".into());
        let p = props(&app);
        assert_eq!((&p["scope"], &p["current"]), (&serde_json::json!("alice"), &serde_json::json!(["opus"])));
        // an open poll shows in the status bar and the task panel
        app.submit("/poll Sub-agents? | yes | no");
        app.panel = Some((Panel::Tasks, 0));
        let view = app.view();
        let [_, Some(dock), Some(layer)] = view.regions() else { panic!("no dock or layer") };
        let (dock, layer) = (serde_json::to_string(&dock.to_json()).unwrap(), serde_json::to_string(&layer.to_json()).unwrap());
        assert!(dock.contains("poll 1 · vote · Sub-agents?") && layer.contains("**poll 1** · 0/0 voted"), "{dock}\n{layer}");
    }

    /// A terminal that says hello as tern does, with plenty of credits, and
    /// counts what is written.
    struct Fake(std::rc::Rc<std::cell::Cell<usize>>, Vec<Vec<u8>>);

    impl tern_sdk::term::Terminal for Fake {
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.set(self.0.get() + bytes.len());
            if bytes.windows(7).any(|w| w == b"tsp;q;{") {
                let hello = r#"{"r":"hello","v":1,"term":"tern","ver":"0.4.3","kinds":["col","text","el"],"features":["flow"],"apc":1048576,"credits":1000000,"cols":160,"dark":true,"reduceMotion":false}"#;
                self.1.push(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes());
                self.1.push(b"\x1b[?62;52;c".to_vec());
            }
            Ok(())
        }
        fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
            if self.1.is_empty() {
                return Ok(None);
            }
            let c = self.1.remove(0);
            buf[..c.len()].copy_from_slice(&c);
            Ok(Some(c.len()))
        }
        fn modes(&mut self, _: bool, _: bool) {}
        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn waker(&self) -> Option<tern_sdk::Waker> {
            None
        }
    }

    /// What a frame costs with a long stream: building the view, and the
    /// whole render (view, the SDK's document and diff, the bytes out).
    #[test]
    #[ignore]
    fn frame_cost() {
        use crate::agents::AgentEvent;
        use crate::hub::Posted;
        use std::time::Instant;
        let mut app = app();
        let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n- `done` moves the task to **review**.\n- A new tool, `review(id, approve, note, findings)`.";
        for i in 0..400 {
            app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
            let input = serde_json::json!({ "command": "cargo test 2>&1 | grep -E 'test result' | head -3" });
            app.agent_event(0, AgentEvent::ToolUse { id: format!("t{i}"), name: "Bash".into(), input });
            app.agent_event(0, AgentEvent::ToolResult { id: format!("t{i}"), is_error: false, text: "test result: ok. 47 passed\n".repeat(80) });
            app.agent_event(0, AgentEvent::Text(post.into()));
        }
        let n = 200;
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(app.view());
        }
        let view = t.elapsed() / n;
        let out = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
        let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
        s.render(sf, app.view()).unwrap();
        let first = out.replace(0);
        let t = Instant::now();
        for _ in 0..n {
            app.input.insert('a');
            s.render(sf, app.view()).unwrap();
        }
        let render = t.elapsed() / n;
        eprintln!("view {view:?}; key + render {render:?}, {} bytes out (first frame {first})", out.get() / n as usize);
    }
}
