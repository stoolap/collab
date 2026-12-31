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

use tern_sdk::ui::{self, Side, Span, Tone, View};
use tern_sdk::{Input, Key, Node, Options, Session, SurfaceOptions, wire::Event, wire::RevealAt, wire::feature};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::{AUTO_HINT, App, AskState, Ev, Filter, Kind, Mark, Panel, ToolState};
use super::{activity, board_item, cut, effort_on, effort_said, part_of, poll_item, screen_activity, setup, stale};
use crate::agents::{Agent, Status, ToolStyle};
use crate::runtime::member::{Job, sign_in::Provider};

/// The builder gets a static name in the target screen's vocabulary.
macro_rules! screen_role {
    ($browser:expr, $suffix:literal) => {
        if $browser { concat!(env!("COLLAB_WEB_ROLE_PREFIX"), $suffix) } else { concat!(env!("COLLAB_TERN_ROLE_PREFIX"), $suffix) }
    };
}
pub(super) use screen_role;

mod board;
pub(super) mod branch_preview;
mod cards;
mod close;
mod composer;
mod composer_bar;
mod dock;
mod event_loop;
mod frames;
pub(super) use frames::Frames;
mod front;
mod inbox;
pub(crate) use inbox::picked;
pub(crate) mod input;
pub(super) mod member_day;
mod members;
mod messages;
mod overlays;
mod reads;
mod reply_pace;
mod review;
#[cfg(test)]
mod session_tests;
mod spend;
pub(super) use spend::ContextChart;
mod tape;
mod text;
mod transcript;
mod view;
mod web_performance;
mod web_screen;
mod web_tape;
pub(super) mod web_tasks;
use cards::*;
pub(super) use cards::{buttons_row, choice_card, choice_footer};
pub use web_screen::WebScreenInbox;
pub(super) use web_screen::{Head, StartDialog, StartInput, StartNotice, StartScreen};
// the terminal's done card says it too
pub(crate) use review::IN_ROOT;
pub(crate) use review::State as Review;
pub(crate) use review::TaskReview;
use text::*;
// the terminal's Help panel lists tern's keys, its tool cards read calls as tern's
pub(crate) use cards::{EDIT_LINES, ToolLine, diff_hunks, input, loud, notice_note, notice_parts, output, prepared, receipt_tone, tool_line};
// the TUI's tray reads a member's cache and a shell's output as tern's
pub(crate) use cards::{job_owner, job_ref, with_cache_state};
pub(crate) use text::{closing, done_task, measure, presence, reply_parts, shot_of, thought_head};
// the TUI's Diff, Plan and Branch panels read their rows as tern's do
pub(super) use text::unheaded;
pub(super) use text::{answers, answers_by, subject, task_named};
pub(crate) use text::{commit_parts, patch_rows, plan_rows, short_age};

/// State shared by the composer and transcript across screens.
#[derive(Default)]
pub(crate) struct State {
    screen: ScreenState,
    pub(super) inbox_search: super::history::inbox::search::State,
    /// The title in Tern's tab.
    pub(super) title: String,
    /// Turn and launch failures, or a process exit after /stop. No provider text.
    pub(super) member_failures: std::collections::HashMap<usize, MemberFailure>,
    /// The transcript entry and local notification reason of each unseen failure.
    pub(super) unseen_failures: std::collections::HashMap<usize, (usize, &'static str)>,
    /// Log each discarded Tern action once per target in this session.
    discarded_entry_actions: std::collections::HashSet<(&'static str, u64)>,
    /// The position in sent messages and the draft to restore after recall.
    pub(super) recall: Option<(usize, String)>,
    /// The composer's draft while a post is open for a reply.
    pub(super) draft: Option<String>,
    /// The answer from a task's question link targets that question, not a later post in its thread.
    pub(crate) task_wait_reply: Option<i64>,
    /// The Tape's task lanes and next message ID when they were read.
    flow_lanes: std::cell::RefCell<(i64, Vec<tape::TaskLane>)>,
    web_tape: web_tape::History,
    pub(super) day_history: member_day::History,
    pub(super) web_tasks: std::cell::RefCell<web_tasks::Cache>,
    pub(super) performance_revision: u64,
    pub(super) performance_stop: u64,
}

/// Capabilities and the view last shown on one screen.
#[derive(Default)]
pub(crate) struct ScreenState {
    pub(super) browser: bool,
    pub(super) inbox_search_keys: bool,
    inbox_search_revealed: u64,
    pub(super) logo: Option<String>,
    spin: Option<String>,
    cols: u32,
    web_cell_width: Option<f64>,
    no_tray: bool,
    pub(super) shell_dismissed: Option<u64>,
    /// The Web member whose details this screen requested, and whether the receipt opened them.
    member_bar_peek: Option<(String, bool)>,
    member_day: std::cell::RefCell<member_day::Day>,
    pub(super) performance_first: bool,
    tape_stage_bucket: Option<i64>,
    tape_story: web_tape::Selection,
    pub(super) task_detail: Option<i64>,
    performance: web_performance::State,
    task_assign: bool,
    background: members::Background,
    hour12: bool,
    pace: bool,
    /// Screen visibility, independent of the group's hidden interval.
    hidden: bool,
    replies: reply_pace::Replies,
    /// Feedback for an action on this screen. It is not part of the group stream.
    notice: Option<ScreenNotice>,
    /// First live entry for this Web connection. Older entries stay in My messages.
    pub(super) web_notices_from: std::cell::Cell<u64>,
    pub(super) shown_decisions: super::decision::ShownDecisions,
    /// The last window that this screen's input opened or closed.
    front_change: Option<front::FrontChange>,
    /// The last frame this screen had acked when the current input was read;
    /// none when its frames are not counted.
    input_acked: Option<u64>,
    /// While Tern hides the pane, the serial the next entry gets: a
    /// message from then on opens when Tern shows the pane again. None
    /// once the person's own input showed it.
    hidden_from: Option<u64>,
    /// A message opened itself when the person came back. Until they type
    /// in its reply, the keys Tern still sends to the main editor go into
    /// the reply, and that editor's Enter sends nothing.
    returned: bool,
    /// The last input of the page that this screen's state holds.
    typed: web_screen::Typed,
    /// How many sends of the Web composer left a draft in it. The page takes
    /// each send for an empty composer until this number changes.
    kept_sends: u32,
    /// The draft the last of them left, until the page edits it as it stands.
    kept_draft: Option<composer::KeptDraft>,
    /// The serial of the conversation opened on an unread message. While it
    /// stays open, Tern is told collab still waits, so the window Tern
    /// brought to the middle stays. None once the person replies
    /// or Tern hides the pane.
    pub(super) held: Option<u64>,
    /// The project check's command was the last field given this screen's
    /// keys. Tern sends raw keys whichever field has them, so they go to
    /// the command, not to the composer.
    pub(super) check_keys: bool,
    /// The last copy and its sequence number, for the toast.
    pub(super) copied: Option<(usize, String)>,
    /// A done's screenshot by path: Tern's blob and size, if it loaded.
    shots: std::collections::HashMap<String, Option<(String, f64, f64)>>,
    /// The frames written to Tern and acked, when the session counts them.
    pub(super) wire: Frames,
    /// The frames the Tern or terminal loop drew, for tests.
    #[cfg(test)]
    pub(crate) frames: usize,
}

struct ScreenNotice {
    serial: usize,
    title: &'static str,
    body: String,
    shown: Instant,
}

impl ScreenState {
    pub(super) fn show_notice(&mut self, title: &'static str, body: String) {
        if self.notice.as_ref().is_some_and(|previous| previous.title == title && previous.body == body && previous.shown.elapsed() < Duration::from_secs(3)) {
            return;
        }
        let serial = self.notice.as_ref().map_or(0, |notice| notice.serial + 1);
        self.notice = Some(ScreenNotice { serial, title, body, shown: Instant::now() });
    }
}

impl std::ops::Deref for State {
    type Target = ScreenState;

    fn deref(&self) -> &Self::Target {
        &self.screen
    }
}

impl std::ops::DerefMut for State {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.screen
    }
}

#[derive(Clone, Copy)]
pub(super) enum MemberFailure {
    Turn,
    Launch,
    /// Some providers stop a turn by exiting their process.
    Stopped,
}

impl State {
    /// A "15:05" the stream keeps, as the person's clock reads it: "3:05 PM"
    /// on a 12-hour one. Any other text stays as it is.
    pub(super) fn clock(&self, at: &str) -> String {
        if !self.hour12 {
            return at.to_owned();
        }
        match chrono::NaiveTime::parse_from_str(at, "%H:%M") {
            Ok(t) => t.format("%-I:%M %p").to_string(),
            Err(_) => at.to_owned(),
        }
    }

    /// Format a clock suffix in a collab-generated line without changing its saved text or Tern's view.
    fn web_clock_suffix(&self, mut text: String) -> String {
        if self.browser
            && self.hour12
            && let Some((prefix, at)) = text.rsplit_once(' ')
        {
            let from = prefix.len() + 1;
            text.replace_range(from.., &self.clock(at));
        }
        text
    }

    pub(super) fn reset_recall(&mut self) {
        self.recall = None;
    }
}

pub(super) fn key_event(k: &tern_sdk::Key) -> Option<KeyEvent> {
    text::key_event(k)
}

/// A button with its key drawn inside, after the label. The screen passes
/// the key its key handler reads, so the label cannot name another key.
pub(super) fn keyed<M>(label: impl Into<String>, key: KeyEvent) -> ui::Button<M> {
    let mut caps = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        caps.push("ctrl".to_owned());
    }
    caps.push(match key.code {
        // as the terminal writes it: (C), Ctrl+D
        KeyCode::Char(c) => c.to_uppercase().to_string(),
        code => match code {
            KeyCode::Enter if std::env::consts::OS == "macos" => "return",
            KeyCode::Enter => "enter",
            KeyCode::Backspace if std::env::consts::OS == "macos" => "delete",
            KeyCode::Backspace => "backspace",
            KeyCode::Delete if std::env::consts::OS == "macos" => "fwd del",
            KeyCode::Delete => "del",
            KeyCode::Left => "left",
            KeyCode::Right => "right",
            KeyCode::Up => "up",
            KeyCode::Down => "down",
            KeyCode::Home => "home",
            KeyCode::End => "end",
            KeyCode::PageUp => "page up",
            KeyCode::PageDown => "page down",
            KeyCode::Tab => "tab",
            KeyCode::BackTab => "back tab",
            KeyCode::Esc => "esc",
            KeyCode::Char(_) | KeyCode::Other => return ui::button(label),
        }
        .to_owned(),
    });
    ui::button(label).keys(caps)
}

pub(crate) fn osc52(text: &str) -> String {
    self::text::osc52(text)
}

/// How many of the last entries the transcript holds.
const SHOWN: usize = 300;
/// How many of a member's entries its sheet holds.
pub(crate) const MEMBER_SHOWN: usize = 60;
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
const REPLY: &str = "layer.inbox.foot";
const INBOX_SEARCH: &str = "layer.inbox.search";
const INBOX_RESULTS: &str = "inbox-results";
/// The why under a poll's options, over the composer.
const WHY: &str = "dock.ballot.why";
/// The / and @ list's id: its items are `{LIST}.{n}`.
const LIST: &str = "layer.ac.sel.list";
/// The field of a note on a line of the Diff panel.
const NOTE: &str = "layer.diff.body.note";
/// The same in the Plan panel.
const PLAN_NOTE: &str = "layer.plan.body.note";
/// The command field of the project check card, over the composer.
pub(super) const CHECK_FIELD: &str = "dock.project-check.step.command";
/// How tall the / and @ list grows at most.
const LIST_LINES: u32 = 8;
/// The role of a post to the person, which collab's sheet marks.
const FOR_ME: &str = "collab.for-me";
/// collab's own sheet: the status strip is part of the screen (no band, the
/// body's 14px rather than the kit's 11.5px), and a post to the person has
/// a bar in the warning color down its body, as the ratatui screen has; the
/// calls in a tray card's closer look scroll in its fixed height, not clipped;
/// a queued post's "waits for" keeps its width, at the row's end;
/// the task pill flush with the tray's right edge, not 42px short of it as
/// tern sets it. The group's segs are in the composer's bar, as omp's
/// status line is (`omp.composer.extras`), with no row of their own. A rule
/// a line, in collab.css.
pub(super) const SHEET: &str = include_str!("collab.css");

#[cfg(test)]
#[path = "tsp/tests/web_keys.rs"]
mod web_keys;
#[cfg(test)]
#[path = "tsp/tests/web_registry.rs"]
mod web_registry;
use super::close_screen::LOGO_SVG;

pub(super) fn logo_blob(session: &mut Session<Msg>) -> Option<String> {
    session.blob(LOGO_SVG.as_bytes().to_vec(), Some("image/svg+xml")).ok()
}

pub(super) fn brand<M>(body: ui::Col<M>, logo: Option<&String>) -> ui::Col<M> {
    let mut body = body.gap(ui::Gap::Sm).prop("align", "center");
    if let Some(blob) = logo {
        body = body.child(ui::image().blob(blob.clone()).alt("collab").w(126.0).h(119.0).key("logo").role("collab.logo"));
    }
    body.child(ui::text("collab").key("word").role("collab.word"))
        .child(ui::text(concat!("v", env!("CARGO_PKG_VERSION"))).key("version").role("collab.version"))
}

/// The working spinner: the bloom in pixels, lit from the centre out.
const SPIN: &str = include_str!("spin.svg");
/// How many of a member's last tool calls its closer look in the tray shows.
pub(crate) const PEEK_CALLS: usize = 8;
/// How many of a member's latest tool calls the Work Tape shows.
const TAPE_SPANS: usize = 200;
/// How many of collab's last task notices the Tape's task lanes read.
const TAPE_FLOW: i64 = 400;
/// How many tasks the Tape shows a lane for, the latest.
const TAPE_TASKS: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EntryAction {
    Read,
    /// The toast's Open: My messages opens on the message.
    Open,
    Retry,
    /// A failure row's Copy error.
    CopyError,
    Unfold(bool),
}

// Debug: a button's use is counted by its variant's name
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PickTarget {
    Completion(String),
    History(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DiffTarget {
    task: i64,
    path: String,
    patch: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Msg {
    /// The SDK list did not name an item in its rendered tree.
    Ignore,
    /// The same as `/web`.
    OpenBrowser,
    NewBrowserCode,
    CloseBrowserInvite,
    /// First-run actions, before the group is open.
    Setup(setup::Action),
    /// The choice for a directory with no git commit, before the group opens.
    NoCommit(super::nocommit::Action),
    GitIdentity(super::nocommit::identity::Action),
    /// The repository trust choice, before the group opens.
    Trust(super::trust::Action),
    SignIn(Provider),
    SignInAction(super::signin::Action),
    AskpassAction(super::askpass::Action),
    EndpointAction(super::other_endpoints::Action),
    /// A saved endpoints field got the keys (no edit) or was edited: the
    /// page it was drawn on, the field.
    EndpointField(u64, usize, Option<super::other_endpoints::Edit>),
    /// Tern submits text from the main composer, not a panel's editor,
    /// with the member watched in the frame it was sent from.
    ComposerSend(String, Option<String>),
    /// Tern submits text from a panel's editor.
    Send(String),
    /// Native editing: UTF-16 `[from, to)` becomes the text, the caret goes
    /// to the cursor; the last is the text's length tern saw.
    Edit(usize, usize, String, usize, usize),
    /// The same in a poll card's why field: offsets past "/vote N n ".
    WhyEdit(usize, usize, String, usize, usize),
    /// Undo in the field the frame drew.
    Undo(super::undo::Field),
    ProjectCheck(u64, super::project_check::Action),
    /// The composer's Stop: every member at work stops.
    StopAll,
    StopPersonalShell(u64),
    ClosePersonalShell(u64),
    /// The composer's send key: what is written goes, to the member watched
    /// in the frame it was clicked in when it names no one.
    Submit(Option<String>),
    /// A click clears only the address that was drawn.
    ClearAddress(String),
    /// A click asked for the keys.
    Focus,
    /// A click in a field that is not the focus asked for the keys: the
    /// field's id. Tern moves its caret only when collab says so.
    FocusField(&'static str),
    /// A button of the permission ask: the ask's entry, allow, and whether always.
    Answer(u64, bool, bool),
    /// A member's card in the tray: its stream, or everything again.
    Open(String),
    /// A tray card's open (double click, ⏎): a member's narrows the stream
    /// to it; a background card's opens as `Open`.
    Watch(String),
    /// The Web member bar's message button: watch the member or show all again.
    ToggleWatch(String),
    /// Stop turn in a member card's menu, or Stop on a background shell's
    /// (its ref, name/id).
    Stop(String),
    /// A tray or Tape action without an equivalent Collab operation.
    TrayAction(TrayAction, String),
    /// Steer in a member card's menu: "!@name " in the composer, to cut in.
    Steer(String),
    /// A chip over the composer: what a member thinks the person writes
    /// next, "@name text", put in the composer to edit and send.
    Suggest(String),
    /// Deliver this queued post now, as `!@name` does.
    SteerQueued(i64, Vec<String>),
    /// Cancel on a queued post: it is taken back.
    CancelQueued(i64),
    /// The tray's Tape button (true) or the Tape's Esc (false).
    Tape(bool),
    TapeMidnight(i64),
    TapeStageWindow(i64),
    TapeStory(i64),
    TapeActivityStory(String),
    TapeExpandSteps(i64),
    TapeTask(i64),
    TapeMember(String),
    TapeDecision(String),
    /// A click on a tray card: its closer look in the tray; empty closes it.
    Peek(String),
    BackgroundOpen(bool),
    BackgroundPeek(String),
    /// The Web member bar requests details; empty closes them on this screen.
    MemberBarPeek {
        name: String,
        show: bool,
    },
    /// A lane of the Tape: that member's stream, the Tape closed.
    Thread(String),
    /// The Web rail toggles the Tasks sheet.
    Tasks,
    WebTask(web_tasks::Action),
    /// A click outside the Ctrl+T or Ctrl+O sheet: it closes.
    ClosePanel,
    /// A click on the filter's seg: the whole stream again.
    ShowAll,
    /// A click on an item of the / or @ list: it is picked, as by ↑↓.
    Pick(usize),
    PickTarget(PickTarget),
    /// A click on the restart seg of a new build: /restart.
    Restart,
    /// Answer the close confirmation.
    ExitDecision(bool),
    /// A click on the Paused seg: /resume.
    Resume,
    /// Retry on a member's failed turn (its entry): it is told to go on.
    Retry(usize),
    /// A click on the bell seg: the person's inbox opens, or closes.
    Inbox,
    InboxSearchFocus,
    InboxSearchEdit(usize, usize, String, usize),
    InboxSearchClear,
    InboxSearchOpen(u64, i64),
    /// A click on the keys seg: the keys and commands open, or close.
    Keys,
    HelpSection(u16),
    /// A click on the $ seg: what the group spent opens, or closes.
    Spend,
    WebPerformance(web_performance::Action),
    OpenPerformance,
    PerformanceDay(Option<member_day::Bounds>),
    SpendDetail(usize),
    SpendContext(usize),
    SpendMember(String, bool),
    /// Spend's members menu opened (true) or closed.
    SpendMembers(bool),
    /// A terminal hit in the current frame.
    Goto(usize),
    /// A Tern action targets the serial drawn in its frame, not a stream index.
    Entry(u64, EntryAction),
    /// A tool card opened (true) or closed: an old one carries its
    /// output from its first opening.
    Unfold(usize, bool),
    /// A row of My messages: its post whole in the sheet; none, the list.
    Read(Option<usize>),
    OpenTaskQuestion(i64, i64),
    /// An option of a poll card: the poll, the option's number.
    Vote(i64, String),
    /// A poll card's Vote: sends the composer's /vote once it has the why.
    Cast(i64),
    /// A poll card's ×: the card goes, its seg stays.
    Later(i64),
    /// An option clicked on the TUI's poll card: the poll, the option's
    /// number; it votes at once.
    Poll(i64, usize),
    /// A poll's seg in the footer bar: its card over the composer, before
    /// any other's, and its post in the stream.
    Ballot(i64),
    Question(i64, usize, super::question::Action),
    /// Approve or Send back on a review card: the task, "ok" or "back".
    Review(i64, String),
    /// A root task's button in the Tasks sheet: plan approval delegated
    /// (false) or revoked (true), as /plan-delegate does.
    PlanDelegation(i64, bool),
    /// Diff on a done notice in review: its change in the Diff panel.
    Diff(i64),
    /// A file in the Diff panel's list: its patch shown.
    DiffFile(usize),
    DiffPath(Option<i64>, String, String),
    /// A line of a task's diff (its row in the file's patch): a note on it
    /// is written.
    DiffLine(std::sync::Arc<DiffTarget>, usize),
    /// A click on the composer's branch seg: the Branch panel opens, or
    /// closes.
    Branch,
    /// A row picked in the Branch picker: a member's branch, a commit or a
    /// pull request, shown in its preview.
    BranchPick(String),
    BranchClearSearch,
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
    CopyProjectPath,
    CopyCommit(String),
    /// A row picked in the /rewind picker, shown in its preview; its
    /// confirm strip's Keep sends it too, which closes the strip.
    RewindPick(String),
    /// A row of the /rewind picker opened (a double click): the confirm
    /// strip asks before it goes back.
    RewindAsk(String),
    /// A row of the /rewind picker taken: the member goes back to before it.
    Rewind(String),
    /// A row picked in the /spawn --resume picker, by its session's id.
    SessionPick(String),
    /// A row of the /spawn --resume picker taken: its member joins.
    Session(String),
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
    SetRole(usize, Option<crate::runtime::hub::Role>),
    /// Review on a plan post (its entry): the Plan panel opens on it.
    Plan(usize),
    /// Approve on a plan post (its entry): approved as it is, unopened.
    PlanApprove(u64),
    /// Send back on a plan post (its entry): the Plan panel opens with
    /// its Send back field.
    PlanBack(u64),
    /// A row of the Plan panel clicked: a note is written on it.
    PlanLine(usize),
    /// The Plan panel's Approve (true) or Send back: its notes go to the
    /// plan's author as one post.
    PlanVerdict(i64, bool),
    PlanSendBack(i64, String),
    PlanCancel(i64, Option<bool>),
    /// Send a plan's notes to its author without a verdict.
    PlanNotes,
}

/// The name a click's use is counted by: the command's it does ("$" for
/// Spend), else its variant's ("Peek"); none for typing, sending and the
/// caret, nor for a click that writes a command to send or picks in a
/// command's picker: that command is counted once, as it is sent.
pub(crate) fn button(m: &Msg) -> Option<String> {
    let command = match m {
        Msg::Spend => "$",
        Msg::Restart => "/restart",
        Msg::Resume => "/resume",
        Msg::StopAll => "/stop",
        Msg::StopPersonalShell(_) => "StopPersonalShell",
        Msg::ClosePersonalShell(_) => "ClosePersonalShell",
        Msg::Cast(_) => "/vote",
        Msg::BranchMerge => "/merge",
        Msg::PlanDelegation(..) => "/plan-delegate",
        Msg::Entry(_, EntryAction::Read) => "Read",
        Msg::Entry(_, EntryAction::Open) => "OpenMessage",
        Msg::Entry(_, EntryAction::Retry) => "Retry",
        Msg::Entry(_, EntryAction::CopyError) => "CopyError",
        Msg::Entry(_, EntryAction::Unfold(_)) => "Unfold",
        Msg::PickTarget(_) => "Pick",
        Msg::DiffPath(..) => "DiffFile",
        Msg::DiffLine(..) => "DiffLine",
        Msg::SpendMember(_, false) => "SpendDetail",
        Msg::SpendMember(_, true) => "SpendContext",
        _ => "",
    };
    if !command.is_empty() {
        return Some(command.to_owned());
    }
    if matches!(
        m,
        Msg::Ignore
            | Msg::ComposerSend(..)
            | Msg::Send(_)
            | Msg::Edit(..)
            | Msg::WhyEdit(..)
            | Msg::Undo(_)
            | Msg::InboxSearchEdit(..)
            | Msg::InboxSearchFocus
            | Msg::WebTask(web_tasks::Action::SearchEdit(..) | web_tasks::Action::SearchFocus)
            | Msg::ProjectCheck(..)
            | Msg::EndpointField(..)
            | Msg::Submit(_)
            | Msg::Focus
            | Msg::FocusField(_)
            | Msg::MemberBarPeek { .. }
            | Msg::PerformanceDay(_)
            | Msg::BackgroundOpen(_)
            | Msg::WebPerformance(_)
            | Msg::Review(..)
            | Msg::Model(_)
            | Msg::Effort(_)
            | Msg::Rewind(_)
            | Msg::Session(_)
            | Msg::Copy(_)
            | Msg::CopyProjectPath
            | Msg::CopyCommit(_)
            | Msg::TrayAction(..)
    ) {
        return None;
    }
    let name = format!("{m:?}");
    Some(name.split('(').next().unwrap_or(&name).to_owned())
}

/// A session when collab runs in tern; none otherwise, or with COLLAB_TSP=0,
/// which keeps the ratatui screen there for a test.
pub(crate) fn connect() -> Option<Session<Msg>> {
    connect_counted().map(|(session, _)| session)
}

/// `connect`, with the frames the session writes and Tern acks counted
/// (`Frames`). Inside tmux the SDK's own connect runs, uncounted: only it
/// knows tmux's pane.
pub(super) fn connect_counted() -> Option<(Session<Msg>, Frames)> {
    let run = crate::platform::run::get();
    if !run.tsp {
        return None;
    }
    let frames = Frames::default();
    // the SDK's connect probes nothing in these: it stays the judge
    let session = if run.sdk_connect || !tern_sdk::term::is_tty() {
        Session::connect(options())
    } else {
        tern_sdk::term::Tty::open().map_err(tern_sdk::Error::from).and_then(|tty| Session::with_terminal(frames::Counted::new(tty, frames.clone()), options()))
    };
    session.ok().flatten().map(|s| (s, frames))
}

fn options() -> Options {
    Options::new().app("collab").version(env!("CARGO_PKG_VERSION")).feature(feature::SEND).feature(feature::EDIT).feature(feature::UNDO)
}

fn log_terminal_error(error: &tern_sdk::wire::ErrorEvent) {
    // A protocol error's message can quote the rejected document, the
    // person's text in it: only the element's id goes in. A stylesheet's
    // quotes collab's own CSS.
    let (kind, what) = match &error.sheet {
        Some(sheet) => ("stylesheet", format!("sheet={sheet} msg={}", error.msg.chars().take(120).collect::<String>())),
        None => ("protocol", format!("id={}", error.id.as_deref().unwrap_or("-"))),
    };
    crate::log!(
        "{} Tern {kind} error: frame={} op={} {what}",
        chrono::Local::now().format("%H:%M:%S"),
        error.s.map_or_else(|| "-".into(), |n| n.to_string()),
        error.op.map_or_else(|| "-".into(), |n| n.to_string())
    );
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TrayAction {
    Kill,
    Dismiss,
    Retry,
}

/// What an input asks of the screen beside the app's state: a field to
/// have the keys after the next frame, an entry to scroll to, or the OSC
/// 52 sequence that puts text on the clipboard.
#[derive(Default)]
pub(crate) struct Effect {
    pub(super) caret: Option<&'static str>,
    /// The entry serial, since more entries may arrive before the next frame.
    pub(crate) reveal: Option<u64>,
    pub(super) scroll: Option<(String, tern_sdk::wire::ScrollBy)>,
    pub(crate) copy: Option<String>,
}

#[cfg(test)]
mod tests;
