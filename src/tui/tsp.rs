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

use super::{App, AskState, Ev, Filter, Kind, Mark, Panel, ToolState, activity, board_item, cut, part_of, poll_item, setup, stale};
use crate::agents::{Agent, Job, Status};

mod cards;
mod text;
use cards::*;
use text::*;
// the terminal's Help panel lists tern's keys, its tool cards read calls as tern's
pub(super) use cards::{EDIT_LINES, KEYS, ToolLine, diff_hunks, input, loud, notice_note, notice_parts, output, tool_line};
// the TUI's tray reads a member's cache and a shell's output as tern's
pub(super) use cards::{job_ref, tail, with_cache_state};
pub(super) use text::{closing, done_task, measure, presence, shot_of};
// the TUI's Diff, Plan and Branch panels read their rows as tern's do
pub(super) use text::{commit_parts, patch_rows, plan_rows, pr_title, short_age};
pub(super) use text::{subject, task_named};

pub(super) fn key_event(k: &tern_sdk::Key) -> Option<crossterm::event::KeyEvent> {
    text::key_event(k)
}

pub(super) fn osc52(text: &str) -> String {
    self::text::osc52(text)
}

/// How many of the last entries the transcript holds.
const SHOWN: usize = 300;
/// How many of a member's entries its sheet holds.
pub(super) const MEMBER_SHOWN: usize = 60;
/// How many commits the Branch picker lists before its "N more".
pub(super) const COMMITS_SHOWN: usize = 5;
/// How many of the stream's latest messages /copy lists.
const COPY_SHOWN: usize = 20;
/// How many of the last tasks done the board lists under "finished".
const FINISHED: usize = 10;
/// How many of the last merges the Spend sheet's cost line shows.
const MERGE_POINTS: usize = 120;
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
pub(super) struct TaskLane {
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

/// The tasks in review, each with what its commit (the one done, else the
/// owner's branch) changes against the main checkout. Runs git: read with
/// `stale`, not on every frame.
pub(super) fn in_review(hub: &crate::hub::Hub, root: &std::path::Path) -> Vec<(i64, String, String)> {
    let mut board = String::new();
    let _ = hub.board(&mut board);
    let mut out = Vec::new();
    for (id, state, _) in board.lines().filter_map(board_item) {
        let (Ok(id), Some((owner, _))) = (id.parse::<i64>(), state.split_once(", in review")) else { continue };
        // done with no commit: in review, with no change to show (task 988)
        if hub.write(|s| s.no_commit(id)).unwrap_or(false) {
            out.push((id, "HEAD".into(), String::new()));
            continue;
        }
        let commit = hub.done_at(id).unwrap_or_else(|| format!("collab/{}", owner.trim_start_matches('@')));
        let stat = crate::server::git(root, &["diff", "--numstat", &format!("HEAD...{commit}")]).map(|o| numstat(&o)).unwrap_or_default();
        out.push((id, commit, stat));
    }
    out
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
            "check.fail" | "check.back" => {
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
    /// First-run actions, before the group is open.
    Setup(setup::Action),
    SignIn(crate::harness::login::Provider),
    SignInAction(super::signin::Action),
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
    SpendDetail(usize),
    /// A post in the inbox: the stream shows it, the inbox closed.
    Goto(usize),
    /// A tool card opened (true) or closed: an old one carries its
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
    /// A row picked in the /rewind picker, shown in its preview; its
    /// confirm strip's Keep sends it too, which closes the strip.
    RewindPick(String),
    /// A row of the /rewind picker opened (a double click): the confirm
    /// strip asks before it goes back.
    RewindAsk(String),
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
    /// A role chip picked in the Members window, for the member at the
    /// index; none takes its role away.
    SetRole(usize, Option<crate::hub::Role>),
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
        if self.sign_in.is_some() && matches!(&m, Msg::Edit(..) | Msg::WhyEdit(..) | Msg::Send(_) | Msg::Focus | Msg::Submit) {
            if let Msg::Send(text) = &m
                && (text == "/stop" || text.starts_with("/stop "))
            {
                let mut names = Vec::new();
                if text == "/stop" {
                    names.push("all".into());
                }
                super::for_each_mention(text, |n| names.push(n.to_owned()));
                self.interrupt(&names);
            }
            return fx;
        }
        match m {
            Msg::Setup(_) => {}
            Msg::SignIn(provider) => self.open_sign_in(provider),
            Msg::SignInAction(super::signin::Action::Cancel) => {
                self.cancel_sign_in();
                fx.caret = Some(EDITOR);
            }
            Msg::SignInAction(action) => {
                if let Some(group) = &mut self.sign_in {
                    fx.copy = group.window.act(action).map(osc52);
                }
            }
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
                self.spend_detail = None;
                self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Spend)).then_some((Panel::Spend, 0));
                if self.panel.is_some() {
                    self.read_codex_limits();
                }
            }
            Msg::SpendDetail(i) => self.toggle_spend_detail(i),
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
                // a post opened: its reply has the keys; back, the composer
                fx.caret = Some(if i.is_some() { REPLY } else { EDITOR });
            }
            // with a vote's why in its card, the composer shows none
            // and sending is Vote, not the TUI's /vote
            Msg::Send(_) | Msg::Submit if self.why_open() => {
                self.cast();
            }
            Msg::Send(text) => {
                if crate::harness::login::Provider::is_return_address(&text) {
                    self.error(crate::harness::login::CLOSED_ADDRESS.into());
                    return fx;
                }
                self.input.set(text);
                self.key(KeyEvent::from(KeyCode::Enter));
            }
            // a click placing the caret, or a selection typed over; one
            // measured on text that has changed since is stale
            Msg::Edit(from, to, text, cursor, len) => {
                if crate::harness::login::Provider::is_return_address(&text) {
                    self.error(crate::harness::login::CLOSED_ADDRESS.into());
                    return fx;
                }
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
                if let Some(provider) = super::sign_in_choice(&m) {
                    self.open_sign_in(provider);
                    return fx;
                }
                if let Some((Panel::Model(i), _)) = self.panel
                    && self.knows_model(&m)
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
                if let Some(provider) = super::sign_in_choice(&m) {
                    self.open_sign_in(provider);
                    return fx;
                }
                if i < self.agents.len() && self.knows_model(&m) && self.agents[i].model.as_deref().unwrap_or("default") != m {
                    self.set_model(i, &m);
                }
                if let (Some((Panel::Members, _)), false) = (&self.panel, self.tern) {
                    let at = self.picker_at(&m);
                    self.panel = self.panel.map(|(p, _)| (p, at));
                }
            }
            Msg::SetEffort(i, e) => {
                if i < self.agents.len() && super::EFFORTS.contains(&e.as_str()) && self.agents[i].effort.as_deref().unwrap_or("default") != e {
                    self.set_effort(i, &e);
                }
            }
            Msg::SetRole(i, role) => {
                if i < self.agents.len() && self.hub.role(&self.agents[i].name) != role {
                    self.set_role(i, role);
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
            Msg::RewindPick(id) => {
                self.rewind_pick = id;
                self.rewind_ask = None;
            }
            Msg::RewindAsk(id) => {
                if let (Some((Panel::Rewind(i), _)), Ok(k)) = (self.panel, id.parse::<usize>())
                    && k < self.agents[i].turns.len()
                {
                    self.rewind_ask = Some((k, self.agents[i].turns.len()));
                }
                self.rewind_pick = id;
            }
            Msg::Rewind(id) => {
                if let (Some((Panel::Rewind(i), _)), Ok(k)) = (self.panel, id.parse::<usize>())
                    && k < self.agents[i].turns.len()
                {
                    // only what the question said: a message since asks again
                    if self.rewind_ask != Some((k, self.agents[i].turns.len())) {
                        return self.on_msg(Msg::RewindAsk(id));
                    }
                    self.rewind_ask = None;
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

    pub(super) fn run_tsp(&mut self, mut s: Session<Msg>, rx: Receiver<Ev>, server: &mut Option<crate::server::Server>, forced: &mut bool) -> io::Result<()> {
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
            let was_signing_in = self.sign_in.is_some();
            self.poll_sign_in();
            self.tick_api_waits();
            if was_signing_in && self.sign_in.is_none() {
                caret = Some(EDITOR);
            }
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
            self.cols = s.caps().cols;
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
            let input = s.next(if self.sign_in.is_some() { Some(Duration::from_millis(100)) } else { wait });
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
                Ok(Some(Input::Key(k))) if self.sign_in.is_some() => {
                    if k.name == "paste" {
                        self.handle(Ev::Paste(k.text.unwrap_or_default()));
                    } else if let Some(k) = key_event(&k) {
                        self.key(k);
                        if self.sign_in.is_none() {
                            caret = Some(EDITOR);
                        }
                    }
                }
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
                self.announce_update();
                self.refresh_git();
                self.retitle();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(Instant::now());
            }
        }
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        let mut shown = "";
        let closed = loop {
            if let Some(result) = closing.poll() {
                break result;
            }
            let line = closing.line();
            if line != shown {
                if let Err(e) = s.render(sf, View::new().main(ui::col().child(ui::text(line)))) {
                    break closing.wait().and(Err(io::Error::other(e)));
                }
                shown = line;
            }
            match s.next(Some(Duration::from_millis(100))) {
                Ok(Some(Input::Key(k))) if key_event(&k).is_some_and(super::closing_abort) && closing.abort() => {
                    *forced = true;
                    break Ok(());
                }
                Err(tern_sdk::Error::InputClosed) => break closing.wait(),
                Err(e) => break closing.wait().and(Err(io::Error::other(e))),
                _ => {}
            }
        };
        let _ = s.write_raw(b"\x1b]7501;state=idle:app=collab\x1b\\");
        // tern acks the last frames late over ssh, after close's 50 ms
        // drain, and the shell prints them: read them here
        let _ = s.pump(Duration::from_millis(300));
        closed.and(s.close().map_err(io::Error::other))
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
            let e = &self.entries[i];
            // a member's thoughts in a row are one rail, as omp's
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
            // a post of another kind than the one before it heads its own,
            // so its kind shows: a design after a plan (plan #9215)
            let kind = |j: usize| {
                let e = &self.entries[j];
                matches!(e.kind, Kind::Post { .. }).then(|| e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map(|k| k.0)).flatten()
            };
            let continued = said(i)
                && prev
                    .is_some_and(|p| said(p) && self.entries[p].who == self.entries[i].who && (kind(p).is_none() || kind(i).is_none() || kind(p) == kind(i)));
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
            let mut ask = tool_card(&e.who, &e.text, "ask", 0, true);
            if let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text)) {
                ask = ask.child(ui::md(body.to_owned()).key("body"));
            }
            dock.push(
                ask.key("ask")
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
            let foot = buttons_row("foot").child(later).child(vote);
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
                    let plan = if e.text.starts_with("[plan] ") && e.post > 0 && self.plan_for_person(j) { Some(j) } else { self.approval_plan(e) };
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
                            .variant(ui::MessageVariant::Bubble)
                            .avatar(ui::avatar(e.who.clone()).seed(e.who.clone()).size(ui::AvatarSize::Sm)),
                    }
                });
                let posts = ui::scroll().key("thread").prop("stick", "end").prop("grow", true).children(posts);
                // the reply answers its newest post not the person's
                let e = self.replying().unwrap_or(&self.entries[i]);
                // in the head, so a long post needs no scroll back up to them
                let nav = buttons_row("nav")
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
            Some((Panel::Inbox, row)) => {
                // the posts to the person as a mail list: a row a post, newest first, who
                // and its kind, its first line, its time and "new" while
                // unread; a click shows it whole here, as Enter on the row
                // ↑↓ pick (semih #7730)
                let rows = self.inbox();
                let picked = rows.get(row as usize).or(rows.last()).map(|r| format!("layer.inbox.posts.{}", r.0)).unwrap_or_default();
                let mine: Vec<Node<Msg>> = rows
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
                    ui::list().key("posts").selected(picked).children(mine).on_select(|id| Msg::Read(id.rsplit('.').next().and_then(|n| n.parse().ok()))).into()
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
        // the time since the first of them started, how many work and who
        // waits for the person, by name, as a card can be out of view (what
        // each does is on its card; plan #8014); the board's pill at its
        // right (the task in work and how many are done; a click opens the
        // whole list)
        let mut activity = ui::row().key("activity").role("omp.hud.activity");
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        if let Some(since) = busy.iter().filter_map(|a| a.since).min() {
            let working = busy.iter().filter(|a| a.status == Status::Working).count();
            let asking: Vec<String> = busy.iter().filter(|a| a.status == Status::Asking).map(|a| format!("@{}", a.name)).collect();
            let mut label = Vec::new();
            if working > 0 {
                label.push(format!("{working} working"));
            }
            if !asking.is_empty() {
                label.push(format!("{} {} for you", asking.join(", "), if asking.len() == 1 { "waits" } else { "wait" }));
            }
            let label = label.join(" · ");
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
        if self.sign_in.is_none() {
            composer = composer.child(ed);
        }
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
        if let Some(group) = &self.sign_in {
            layer.push(group.window.tern(&self.sign_in_waiting(), Msg::SignInAction));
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
            .children(members.into_iter().map(|a| tray_card(a, self.hub.role(&a.name), board)))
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
        let mut meta = meta.join(" · ");
        with_cache_state(a, |cache| {
            if let Some((text, _)) = cache {
                meta.push_str(text);
            }
        });
        let mut head = ui::row()
            .key("head")
            .role("omp.tray.peek.head")
            .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", status))
            .child(ui::text(me.clone()).key("name").role("omp.tray.name").prop("wrap", "none"))
            .child(
                ui::text(meta.replace('\n', " "))
                    .key("meta")
                    .role("omp.tray.peek.meta")
                    .prop("wrap", "none")
                    .prop("truncate", "end")
                    .prop("grow", 1)
                    .prop("shrink", 1),
            );
        if let Some(t) = a.doing_for().filter(|_| status == "running" || a.doing_since.is_some()) {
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
            facts.push(super::context_words(a));
        }
        if a.cost() > 0.0 {
            facts.push(format!("${:.2}", a.cost()));
        }
        facts.extend(super::requests(a));
        facts.extend(self.openai_limits(a));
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
            .child(ui::text(format!("{} · /help", self.wakes())).key("tip").role("collab.tip"))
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
        // read again only when a message was written since (task 1003)
        let mut kept = self.flow_lanes.borrow_mut();
        let next = self.hub.next_msg();
        if kept.0 != next {
            let mut flow = Vec::new();
            if self.hub.flow(TAPE_FLOW, &mut flow).is_ok() {
                kept.1 = task_lanes(&flow);
                kept.1.sort_by_key(|l| l.id);
                kept.0 = next;
            }
        }
        let tasks: Vec<&TaskLane> = kept.1.iter().filter(|l| l.stages.iter().any(|s| s.2.is_none_or(|t1| t1 >= began))).collect();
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
        // a metric's last value per task, in task order
        // none of $0: no turn costs nothing, so it is a cost never counted,
        // as before 359 every one was
        self.hub
            .measured(|all| {
                // one pass over them: there can be 100k (task 1002)
                let (mut merges, mut tasks) = (Vec::new(), Vec::new());
                for m in all.iter().filter(|m| m.last > 0.0) {
                    match m.name.as_str() {
                        "group cost" => merges.push(m.last),
                        "cost" => tasks.push(m.last),
                        _ => {}
                    }
                }
                (merges, tasks)
            })
            .unwrap_or_default()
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
        let api_active = self.hub.api_spend.is_api();
        let plan_active = Self::spend_plan_active(&members, api_active);
        let total = self.hub.api_spend.group();
        let api_total = total.api;
        // a section per provider under its heading, OpenAI then Claude; one
        // with nothing to show has none (task 1100)
        let mut openai: Vec<Node<Msg>> = Vec::new();
        if plan_active {
            openai.push(ui::text(super::PLAN_USAGE).key("plan-usage").into());
        }
        if api_active || api_total.requests > 0 {
            openai.push(ui::text(format!("OpenAI API · {}", super::api_estimate(api_total))).key("api-usage").into());
            // the key's limits once, from the newest response
            if let Some((words, low)) = self.api_limits_line().filter(|_| api_active) {
                let span = if low { ui::span(words).style(ui::Token::Warning) } else { ui::span(words) };
                openai.push(ui::text(span).key("api-limits").into());
            }
            openai.push(ui::text(super::API_EXCLUSIONS).key("api-exclusions").into());
            if api_total.long_context {
                openai.push(ui::text(super::API_LONG_CONTEXT).key("api-long-context").into());
            }
        }
        let mut claude: Vec<Node<Msg>> = Vec::new();
        let claude_unknown = super::claude_limits_unknown(&members);
        if claude_unknown {
            claude.push(ui::text(super::CLAUDE_NO_LIMITS).key("no-limits").into());
        }
        // the account's usage limits, as the last call left them: a bar
        // each, warning past 75% and bad past 90%
        for l in super::shown_limits(&self.limits) {
            let (provider, window) = super::limit_window(&l.name);
            let section = match provider {
                "OpenAI" if !api_active => &mut openai,
                "Claude" if !claude_unknown => &mut claude,
                _ => continue,
            };
            let caption = format!("{window} limit · {:.0}% · resets {}", l.used * 100.0, super::resets_at(l.resets));
            let bar = ui::meter().value(l.used).thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) }).style(ui::MeterStyle::Bar);
            section.push(ui::col().key(l.name.clone()).child(ui::text(caption)).child(bar).into());
        }
        for (company, children) in [("OpenAI", openai), ("Claude", claude)] {
            if !children.is_empty() {
                let heading: Node<Msg> = ui::text(company).key("heading").role("omp.usage.stat.label").into();
                rows.push(ui::col().key(format!("limits-{company}")).gap("sm").child(heading).children(children).into());
            }
        }
        if merges.len() > 1 {
            // in task order, the last MERGE_POINTS, as the terminal's line
            // has the last that fit: each point is a node a frame (task
            // 1002); an old task merged late is left out with the rest
            let shown = &merges[merges.len().saturating_sub(MERGE_POINTS)..];
            let points: Vec<_> = shown.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
            let last = if shown.len() < merges.len() { format!(", the {} highest-numbered tasks", shown.len()) } else { String::new() };
            let summary = format!("each merge's group cost{last}, ${:.2} → ${:.2}", shown[0], shown[shown.len() - 1]);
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
        // drop, and the dashed line is where a merge compacts it
        if members.iter().any(|a| !a.contexts.is_empty()) {
            let lines: Vec<_> = members
                .iter()
                .filter(|a| !a.contexts.is_empty())
                .map(|a| ui::Series::new(a.contexts.iter().map(|&c| Some((c / 1000) as f64)).collect::<Vec<_>>()).label(format!("@{}", a.name)))
                .collect();
            let at =
                ui::ChartMark { value: (super::COMPACT_AT / 1000) as f64, title: Some("compacted past this after a merge".into()), ..ui::ChartMark::default() };
            rows.push(
                ui::chart(ui::ChartKind::Line)
                    .multi_series(lines)
                    .marks(vec![at])
                    .unit("K")
                    .summary(format!(
                        "context at each turn's end; a merge compacts past {}K, a turn with no task past {}K",
                        super::COMPACT_AT / 1000,
                        super::TURN_COMPACT_AT / 1000
                    ))
                    .key("contexts")
                    .into(),
            );
        }
        if let Some(map) = self.activity_map() {
            rows.push(map);
        }
        let mut list = ui::list().key("members").on_select(|id| Msg::SpendDetail(id.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX)));
        for (i, a) in self.spend_members() {
            let shown = self.spend_detail == Some(i);
            let label = format!("@{}", a.name);
            let mark = if shown {
                " ▾"
            } else if a.tokens[0] > 0 {
                " ▸"
            } else {
                ""
            };
            let context = format!("· {}{mark}", super::spend_context(a));
            list = list.child(ui::item(label).key(i).detail(context).value(self.spend_member_value(a)));
            if shown && let Some(text) = super::requests(a) {
                list = list.child(ui::item(text).key("counts").disabled(true));
            }
        }
        rows.push(list.into());
        if plan_active {
            rows.push(ui::text(ui::span(crate::harness::openai::MANAGE_USAGE_LABEL).href(crate::harness::openai::MANAGE_USAGE)).key("manage-usage").into());
        }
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
        // a conversation opened reads from its newest line; left, its row
        // on the list is the one picked (semih #7730)
        let row = match (self.reading, i) {
            (Some(r), None) => {
                let thread = self.thread(r);
                self.inbox().iter().position(|row| thread.contains(&row.0)).unwrap_or(0) as u16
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
        if self.waits_for_sign_in(&a.name) {
            badges.push(serde_json::json!({ "text": "waits for the user", "tone": "error" }));
        }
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
        if let Some(t) = a.doing_for() {
            stats.insert("age".into(), (t.elapsed().as_millis() as u64).into());
        }
        let mut row =
            ui::node("agent").key(a.name.clone()).prop("name", me).prop("status", status).prop("task", task).prop("badges", badges).prop("stats", stats);
        // its role as tern's agent type, dim after its name (semih #9056)
        if let Some(r) = self.hub.role(&a.name) {
            row = row.prop("agent", r.name());
        }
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
            facts.push(super::context_words(a));
        }
        facts.extend(super::requests(a));
        facts.extend(self.openai_limits(a));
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
        // the last tasks done, which left the board (semih #6883)
        let mut finished = Vec::new();
        let _ = self.hub.finished(FINISHED, &mut finished);
        if tops.is_empty() && finished.is_empty() {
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
            let title = if phases.is_empty() && finished.is_empty() { None } else { Some("other tasks") };
            phases.push(serde_json::json!({ "id": "tasks", "title": title, "items": lone }));
        }
        if !finished.is_empty() {
            let items: Vec<serde_json::Value> = finished
                .iter()
                .map(|(n, title, owner)| {
                    let mut item = serde_json::json!({ "id": n.to_string(), "text": format!("{n} · {title}"), "status": "done" });
                    if let Some(o) = owner {
                        item["note"] = format!("@{o}").into();
                    }
                    item
                })
                .collect();
            phases.push(serde_json::json!({ "id": "finished", "title": "finished", "items": items }));
        }
        // a task's measurements in its line's note: "q6 12.5 → 7.25 ms (3)"
        // (poll 11)
        let _ = self.hub.measured(|all| {
            for item in phases.iter_mut().flat_map(|p| p["items"].as_array_mut().into_iter().flatten()) {
                let Some(id) = number(&item["id"]) else { continue };
                let said: Vec<String> = crate::store::measured_of(all, id).iter().map(measure).collect();
                if said.is_empty() {
                    continue;
                }
                let note = item["note"].as_str().into_iter().map(str::to_owned).chain(said).collect::<Vec<_>>().join(" · ");
                item["note"] = note.into();
            }
        });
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

    /// Every 15 s, on either screen: whether a newer collab waits, the main
    /// checkout's branch, the members' branches and the tasks in review.
    /// git runs on a thread of its own, one at a time, so the screen never
    /// waits on it; Ev::Git brings what it read.
    pub(super) fn refresh_git(&mut self) {
        self.head = head(&self.paths.root);
        let (root, hub) = (self.paths.root.clone(), self.hub.clone());
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
        let read = move || Ev::Git(stale(&root), super::branches(&root, &names), in_review(&hub, &root));
        match self.tx.clone() {
            Some(tx) if !self.reading_git => {
                self.reading_git = true;
                let _ = thread::Builder::new().name("git".into()).spawn(move || {
                    let _ = tx.send(read());
                });
            }
            Some(_) => {}
            None => self.handle(read()),
        }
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
        let row = buttons_row("plan");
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

    /// Plan entry `p` is for the person, so it has Approve and Review:
    /// collab's plan.user notice said it waits for them, or it names them
    /// or answers theirs. A plan among members has none (plan #9215).
    pub(super) fn plan_for_person(&self, p: usize) -> bool {
        let e = &self.entries[p];
        let mut named = false;
        // as the hub addresses: a name in a quote or code is an example
        crate::hub::for_each_addressed(&e.text, |m| named |= m == self.opts.human);
        self.waiting_plans.contains(&e.post) || named || self.answers_mine(&e.text)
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
        // one from plan mode approved already, whose author went on with
        // it: not approved again (bob, semih #8457)
        let post = self.entries[i].post;
        if let Ok(Some((author, ..))) = self.hub.write(|s| s.plan(post)).map(|p| p.filter(|p| p.1 == "plan.approved")) {
            self.panel = None;
            self.drop_note();
            return self.info(format!("plan #{post} is approved already: @{author} left plan mode with it"));
        }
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
        let acts = buttons_row("acts")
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
    fn context_picker(&self) -> Node<Msg> {
        use ui::{BadgeSpec, PickerItem, Tone};
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let items: Vec<PickerItem> = members
            .iter()
            .map(|a| {
                let mut item = PickerItem::new(&a.name, format!("@{}", a.name));
                item.mark = Some(serde_json::json!({"text": a.name, "seed": a.name}));
                if a.window > 0 {
                    item.detail = Some(format!("{} tokens", super::of_window(a)).into());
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
            // an OpenAI member's: its last request's tokens (task 992)
            let requested = super::requested(a, self.route(a));
            let saved = self.usages.get(&a.name).filter(|_| a.harness.features().context).or(requested.as_ref());
            let wait = match a.status {
                // an OpenAI member's context is its session's, kept across a restart
                Status::NotStarted | Status::Exited if a.harness != crate::harness::Kind::OpenAi => {
                    Some(format!("@{} is not running: it has no context", a.name))
                }
                // a saved table is shown meanwhile, brought to now
                _ if saved.is_some() => None,
                _ if a.harness == crate::harness::Kind::OpenAi => Some(super::unmeasured(a)),
                _ if a.window > 0 => Some(format!("{} tokens; its table by category comes once @{}'s turn ends", super::of_window(a), a.name)),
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
    /// A picker's row for model `m`: an alias by the version it runs on,
    /// "anthropic/claude-opus-5-5" (semih #7829), as a member on it said,
    /// else as its program last did.
    fn listed(&self, m: &str) -> String {
        let kind = crate::harness::Kind::of(Some(m));
        let f = kind.features();
        if m == "default" || !f.bare_aliases {
            return super::shown(m);
        }
        let Some(&(_, known)) = f.versions.iter().find(|(alias, _)| *alias == m) else { return super::shown(m) };
        // a member's own, run by the same program and of the same family
        // ("claude-opus-"): another company's model is not it (alice #7852, #7877)
        let family = known.find(m).and_then(|at| known.get(..at + m.len() + 1));
        let seen = self
            .agents
            .iter()
            .filter(|a| a.harness == kind)
            .filter_map(|a| a.init.as_ref())
            .map(|x| x.model.as_str())
            .find(|v| family.is_some_and(|f| v.starts_with(f)));
        format!("{}{}", f.prefix, seen.unwrap_or(known))
    }

    /// The /model picker: the models member `i` can switch to, the one it
    /// is on picked and marked.
    fn model_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let on = a.model.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                let mut detail = match m.as_str() {
                    "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                    _ => name,
                };
                if m == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                item.icon = Some(if m == on { "check" } else { "cpu" }.into());
                if m != "default" {
                    let provider = crate::harness::Kind::of(Some(&m)).features().icon;
                    item.mark = Some(serde_json::json!({ "text": m, "icon": provider }));
                }
                item
            })
            .collect();
        ui::picker()
            .key("model")
            .size(ui::PickerSize::Md)
            .title(format!("Model · @{}", a.name))
            .subtitle(match super::unlisted() {
                Some(why) => format!("Runs on {}; a switch starts its prompt cache cold; {why}", self.model_of(i)),
                None => format!("Runs on {}; a switch starts its prompt cache cold", self.model_of(i)),
            })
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
                    Status::Exited if a.crashed => ui::Tone::Error,
                    Status::Idle | Status::NotStarted | Status::Exited => ui::Tone::Muted,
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
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                if m == "default" {
                    item.detail = Some(self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")).into());
                    item.icon = Some("settings".into());
                } else {
                    item.detail = (!name.is_empty()).then(|| name.into());
                    let provider = crate::harness::Kind::of(Some(&m)).features().icon;
                    item.mark = Some(serde_json::json!({ "text": m, "icon": provider }));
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
        let efforts = super::EFFORTS;
        let tabs = std::iter::once(&"default").chain(&efforts[..efforts.len() - 1]).fold(
            ui::buttons().key("effort").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Effort"),
            |b, &e| {
                let button = ui::button(e).key(e).role(format!("collab.effort.{e}")).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm);
                b.child(button.on(e == effort).on_click(Msg::SetEffort(i, e.to_owned())))
            },
        );
        // its role as its effort, none first: collab picks as before
        let role = self.hub.role(&a.name);
        let roles =
            super::ROLES.into_iter().fold(ui::buttons().key("role").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Role"), |b, r| {
                let label = r.map_or("none", crate::hub::Role::name);
                b.child(ui::button(label).key(label).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm).on(r == role).on_click(Msg::SetRole(i, r)))
            });
        let role_head =
            ui::text(vec![ui::span("Role · ").style(ui::Token::Muted), ui::span(role.map_or("none", crate::hub::Role::name)).style(ui::Token::Strong)]);
        // two groups, apart as the member row is from them (semih #9041)
        let pick = ui::col()
            .key("effort-pick")
            .gap(ui::Gap::Lg)
            .child(ui::col().key("effort-group").child(head).child(tabs))
            .child(ui::col().key("role-group").child(role_head).child(roles));
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let route = if a.harness != crate::harness::Kind::OpenAi {
            ""
        } else if self.uses_api(a) {
            " · API"
        } else {
            " · plan"
        };
        picker = picker
            .scope(a.name.clone())
            .subtitle(format!("@{} runs on {} at {effort} effort{route}; a click switches it", a.name, self.model_of(i)))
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
            .into_iter()
            .map(|e| {
                let n = super::EFFORTS.iter().position(|&x| x == e).unwrap_or(0);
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
        let mut picker = ui::picker();
        // a click picks a row, opening one asks: going back cuts the
        // conversation (semih #9716)
        if let Some((k, _)) = self.rewind_ask {
            picker = picker
                .confirm(ui::Confirm { text: self.rewind_question(i, k), act: Some("rewind".into()), label: Some("Rewind".into()) })
                .on_action("rewind", Msg::Rewind(k.to_string()))
                .on_action("cancel", Msg::RewindPick(k.to_string()));
        }
        picker
            .key("rewind")
            // collab.css keeps its rows off the head
            .role("collab.rewind")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title(format!("Rewind @{}", a.name))
            .subtitle("Back to before a message; files stay as they are".to_owned())
            .icon("history")
            .noun("messages")
            .items(items)
            .selected(picked.map(|k| k.to_string()).unwrap_or_default())
            .on_select(|id| Msg::RewindPick(id.to_owned()))
            .on_activate(|id| Msg::RewindAsk(id.to_owned()))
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
            let acts = buttons_row("acts")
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
        let charts = self.hub.measured(|all| {
            let measured = crate::store::measured_of(all, task).iter().filter(|m| m.values.len() > 1);
            measured
                .map(|m| {
                    let points: Vec<_> = m.values.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
                    // small: a line in the card, not the card's bulk
                    let mut chart = ui::chart(ui::ChartKind::Line).size(ui::Size::Sm).series(points).summary(measure(m)).last(true);
                    if !m.unit.is_empty() {
                        chart = chart.unit(m.unit.clone());
                    }
                    chart.key(format!("metric.{}", m.name))
                })
                .collect::<Vec<_>>()
        });
        for chart in charts.into_iter().flatten() {
            card = card.child(chart);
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
        buttons_row("review").child(diff).child(button("Approve", "ok")).child(button("Send back", "back"))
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
        // a member's words to the group and the person in a bubble, as the
        // person's own are (semih #10941)
        let bubble = || head(ui::message(), "reply").prop("side", "start").variant(ui::MessageVariant::Bubble);
        let message = || -> Node<Msg> { bubble().child(ui::md(e.text.clone()).key("t")).into() };
        match e.kind {
            // its references set off as code, as they stood out in the composer
            Kind::Mine => head(ui::message(), "prompt").prop("side", "end").child(ui::md(super::refs::marked(&e.text)).key("t")).into(),
            Kind::Thinking => self.thoughts(&[i]),
            Kind::Post { to_me } => {
                // the post's kind goes by the time, quiet: "21:25 · finding"
                let m: Node<Msg> = match e.text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
                    Some((kind, body)) => {
                        let m = bubble().prop("time", format!("{} · {kind}", e.at)).child(ui::md(body.to_owned()).key("t"));
                        // a plan, line by line to note and answer; from the
                        // notice that it waits for the person too
                        let plan = if kind == "plan" && e.post > 0 && self.plan_for_person(i) { Some(i) } else { self.approval_plan(e) };
                        if let Some(j) = plan { m.child(self.plan_buttons(j)).into() } else { m.into() }
                    }
                    None => message(),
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
            Kind::Text => message(),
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
                let mut card = tool_card(&e.who, &e.text, status, 0, true).key(i);
                if let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text)) {
                    card = card.child(ui::md(body.to_owned()).key("body"));
                }
                card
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
            Kind::Info if matches!(e.topic.as_str(), "failed" | "retried" | "btw failed" | "btw retried") => {
                // a side question's Retry asks it again aside
                let said = if e.topic.starts_with("btw") { "side answer" } else { "turn" };
                let mut head =
                    vec![ui::span(format!("@{}'s {said} failed", e.who)).style(ui::Token::Error), ui::span(format!(" · {}", e.detail)).style(ui::Token::Dim)];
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
                    "failed" if let Some(provider) = crate::harness::login::Provider::in_error(&e.detail) => row
                        .child(ui::button(provider.button()).key("sign-in").on_click(Msg::SignIn(provider)))
                        .child(ui::button("Retry").key("retry").on_click(Msg::Retry(i))),
                    "failed" | "btw failed" => row.child(ui::button("Retry").key("retry").on_click(Msg::Retry(i))),
                    _ => row.child(ui::text(ui::span("retried").style(ui::Token::Dim)).key("retried")),
                };
                row.into()
            }
            Kind::Info if e.topic == "spawn models" => ui::col()
                .key(i)
                .child(ui::text(e.text.clone()).key("usage"))
                .children(
                    e.detail.split(' ').filter_map(crate::harness::login::Provider::named).map(|p| ui::button(p.button()).key(p.id()).on_click(Msg::SignIn(p))),
                )
                .into(),
            // the color is the span's: tern draws no text's tone in the stream;
            // collab's word dim as its quiet notices, its errors red
            Kind::Info => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(i).prop("chatPart", "notice").into(),
            Kind::Error => ui::text(ui::span(e.text.clone()).style(ui::Token::Error)).key(i).prop("chatPart", "notice").into(),
        }
    }
}

#[cfg(test)]
mod tests;
