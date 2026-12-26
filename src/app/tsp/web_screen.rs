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

//! Connect authenticated browser transports to the TSP loop. The network
//! side owns authentication and closing a superseded socket.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tern_sdk::term::{Terminal, Waker};
use tern_sdk::ui::{self, Node};
use tern_sdk::wire::ScrollBy;

use super::{App, Input, Msg, RevealAt, ScreenState, Session, SurfaceOptions, View, frames};
use crate::app::close_screen::{Problem, stopping};
use crate::app::news::Seen;

mod start;
pub(in crate::app) use start::StartDialog;
pub(in crate::app) use start::StartNotice;
pub(in crate::app) use start::{Head, StartInput, StartScreen};

pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// The newest authenticated browser transport, waiting for the screen loop.
#[derive(Clone, Default)]
pub struct WebScreenInbox(Arc<Inbox>);

#[derive(Default)]
struct Inbox {
    generation: AtomicU64,
    slot: Mutex<Slot>,
    starting: AtomicBool,
}

#[derive(Default)]
struct Slot {
    accepted: bool,
    peer: Option<Peer>,
    notify: Option<Wake>,
}

struct Peer {
    generation: u64,
    terminal: Box<dyn Terminal + Send>,
    wake: Wake,
}

impl WebScreenInbox {
    /// Invalidate the previous connection before sending `open` to a new tab.
    /// Call under the network side's lock that orders authenticated opens.
    pub fn reserve(&self) -> u64 {
        let (generation, old, notify) = {
            let mut slot = self.slot();
            let generation = self.0.generation.fetch_add(1, Ordering::AcqRel) + 1;
            slot.accepted = false;
            (generation, slot.peer.take(), slot.notify.clone())
        };
        if let Some(notify) = notify {
            notify();
        }
        drop(old);
        generation
    }

    /// Supply the transport after the tab's binary hello. Return false if a
    /// newer connection took its place. `wake` interrupts both the terminal
    /// read and the SDK's wait. The terminal's writes must have a bound.
    pub fn attach(&self, generation: u64, terminal: Box<dyn Terminal + Send>, wake: Wake) -> bool {
        let notify = {
            let mut slot = self.slot();
            if !self.current(generation) || slot.accepted {
                return false;
            }
            slot.peer = Some(Peer { generation, terminal, wake });
            slot.accepted = true;
            slot.notify.clone()
        };
        if let Some(notify) = notify {
            notify();
        }
        true
    }

    /// While the group starts, the page gets no file and changes none.
    pub(in crate::app) fn set_starting(&self, starting: bool) {
        self.0.starting.store(starting, Ordering::Release);
    }

    pub(in crate::app) fn starting(&self) -> bool {
        self.0.starting.load(Ordering::Acquire)
    }

    /// Leave a used transport for the next screen, unless a newer connection
    /// took its place.
    fn give_back(&self, peer: Peer) {
        let mut slot = self.slot();
        if self.current(peer.generation) {
            slot.peer = Some(peer);
        }
    }

    fn current(&self, generation: u64) -> bool {
        generation != 0 && self.0.generation.load(Ordering::Acquire) == generation
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.0.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn notify(&self, wake: Option<Wake>) {
        self.slot().notify = wake;
    }

    pub(super) fn take(&self, title: String, notify: Wake) -> Option<Worker> {
        let peer = self.slot().peer.take()?;
        Some(Worker::start(self.clone(), peer, title, notify))
    }
}

/// Transports end their read when woken and give the SDK the same Waker.
struct Transport(Box<dyn Terminal + Send>, Option<Waker>);

impl Terminal for Transport {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let read = self.0.read(buf, timeout)?;
        // The SDK handles acks internally. Return to the worker after it
        // processes one even if no application input follows it.
        if read.is_some_and(|n| n > 0)
            && let Some(waker) = &self.1
        {
            waker.wake();
        }
        Ok(read)
    }

    fn restore(&mut self) -> io::Result<()> {
        self.0.restore()
    }

    fn modes(&mut self, paste: bool, kitty: bool) {
        self.0.modes(paste, kitty);
    }

    fn waker(&self) -> Option<Waker> {
        self.1.clone()
    }
}

/// The page's own numbers for what the person types. The page draws an input
/// before the program answers: a frame says the last number it holds, so the
/// page draws only the inputs after it on top. Each input comes between
/// `{"ev":"typing"}` and `{"ev":"typed","n":N}`, and no frame goes out
/// between the two: it would show the text of an input without its number.
#[derive(Default)]
pub(super) struct Typed {
    open: bool,
    last: u64,
}

impl Typed {
    /// Takes the page's two events. True when a frame has a new number to
    /// say, None for any other input.
    fn take(&mut self, input: &Input<Msg>) -> Option<bool> {
        let Input::Event(super::Event::Unknown(raw)) = input else { return None };
        match raw.get("ev")?.as_str()? {
            "typing" => {
                self.open = true;
                Some(false)
            }
            "typed" => {
                self.open = false;
                self.last = raw.get("n").and_then(serde_json::Value::as_u64).unwrap_or(self.last);
                Some(true)
            }
            _ => None,
        }
    }

    /// Writes the number on a region of the page's frame. Tern gets none.
    pub(super) fn on(&self, region: impl Into<Node<Msg>>) -> Node<Msg> {
        region.into().prop("typed", self.last)
    }
}

pub(super) struct Opened {
    pub(super) surface: String,
    pub(super) no_tray: bool,
    pub(super) hour12: bool,
    pub(super) pace: bool,
    pub(super) cols: u32,
    pub(super) cell_width: Option<f64>,
    pub(super) logo: Option<String>,
}

pub(super) enum Notice {
    Opened(Opened),
    Input {
        input: Box<Input<Msg>>,
        cols: u32,
        cell_width: Option<f64>,
        /// The last frame acked when the input was read: more acks can come
        /// while it waits in the queue.
        acked: Option<u64>,
    },
}

pub(super) struct Scene {
    pub(super) view: View<Msg>,
    /// The image that `view` shows for the first time.
    pub(super) shot: Option<Vec<u8>>,
    pub(super) reveal: Option<String>,
    pub(super) focus: Option<String>,
}

pub(super) enum Command {
    Scene(Box<Scene>),
    Scroll(String, ScrollBy),
    /// Bytes for the tab as they are: an OSC 52 copy or an OSC 7501 status.
    Raw(String),
    Close(Box<View<Msg>>),
}

#[derive(Default)]
struct Control {
    ready: AtomicBool,
    stop: AtomicBool,
    ended: AtomicBool,
}

/// The loop owns the controls, not the SDK. A blocked transport must never
/// hold the App loop or make it wait for a thread join.
pub(super) struct Worker {
    generation: u64,
    pub(super) frames: frames::Frames,
    pub(super) notices: Receiver<Notice>,
    commands: SyncSender<Command>,
    done: Receiver<()>,
    control: Arc<Control>,
    wake: Wake,
    closing: bool,
}

impl Worker {
    fn start(inbox: WebScreenInbox, peer: Peer, title: String, notify: Wake) -> Self {
        let Peer { generation, terminal, wake } = peer;
        let (commands, receive) = mpsc::sync_channel(16);
        let (send, notices) = mpsc::sync_channel(32);
        let (finish, done) = mpsc::channel();
        let frames = frames::Frames::default();
        let control = Arc::new(Control::default());
        let counted = frames.clone();
        let worker_control = control.clone();
        let spawn = crate::platform::log::spawn(thread::Builder::new().name("collab-web-screen".into()), move || {
            let drive = Drive { inbox, generation, control: worker_control, notify, send, receive };
            let waker = terminal.waker();
            let _ = drive.run(Transport(terminal, waker), counted, title);
            drop(finish);
        });
        if spawn.is_err() {
            control.ended.store(true, Ordering::Release);
        }
        Self { generation, frames, notices, commands, done, control, wake, closing: false }
    }

    pub(super) fn current(&self, inbox: &WebScreenInbox) -> bool {
        inbox.current(self.generation)
    }

    pub(super) fn ended(&self) -> bool {
        self.control.ended.load(Ordering::Acquire)
    }

    /// No SDK frame is waiting for credit, and there is no scene in flight.
    pub(super) fn take_credit(&self) -> bool {
        self.control.ready.swap(false, Ordering::AcqRel)
    }

    pub(super) fn send(&self, command: Command) -> bool {
        if self.commands.try_send(command).is_err() {
            self.control.stop.store(true, Ordering::Release);
            (self.wake)();
            return false;
        }
        (self.wake)();
        true
    }

    fn close(&mut self, view: View<Msg>) {
        self.closing = self.send(Command::Close(Box::new(view)));
        if self.closing && matches!(self.done.recv_timeout(CLOSE_WAIT), Err(mpsc::RecvTimeoutError::Timeout)) {
            self.closing = false;
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !self.closing {
            self.control.stop.store(true, Ordering::Release);
            (self.wake)();
        }
    }
}

struct Drive {
    inbox: WebScreenInbox,
    generation: u64,
    control: Arc<Control>,
    notify: Wake,
    send: SyncSender<Notice>,
    receive: Receiver<Command>,
}

/// The largest image file a card shows. A transport takes no message over
/// 8 MiB, and an image goes as base64, 4/3 of its file.
const SHOT_BYTES: u64 = 5 << 20;
/// The image files of the cards that arrive together, a new tab's among them.
const SHOTS_BYTES: u64 = 8 << 20;
const CLOSE_WAIT: Duration = Duration::from_millis(250);
/// How often a worker with a full queue looks again.
const NOTICE_RETRY: Duration = Duration::from_millis(2);

/// The two parts of an OSC 7501 record's `body` that the tab gets with
/// `more` bytes after them. A custom title has no size limit: it is left out
/// if it would make the Web decoder drop the record. Tern's copy keeps it.
fn fitted(body: &str, more: usize) -> (&str, &str) {
    if body.len() + more > 2048
        && let Some((head, title)) = body.split_once(":title=")
    {
        (head, title.find(":msg=").map_or("", |at| &title[at..]))
    } else {
        (body, "")
    }
}

/// The end of the tab's copy of an OSC 7501 record: `quiet=1` when the
/// person sees it in Tern.
fn status_tail(quiet: bool) -> &'static str {
    if quiet { ":quiet=1\x1b\\" } else { "\x1b\\" }
}

/// Where the person is: at the page that has the focus, at Tern while it
/// shows the pane and had their last input, or at neither.
pub(super) fn seen(web: Option<&Browser>, tern_shown: bool, tern_pressed_at: Option<Instant>) -> Seen {
    if web.is_some_and(Browser::here) {
        Seen::Here
    } else if web.map_or(tern_shown, |web| web.quiet(tern_shown, tern_pressed_at)) {
        Seen::Tern
    } else {
        Seen::Away
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        self.control.ended.store(true, Ordering::Release);
        (self.notify)();
    }
}

impl Drive {
    fn active(&self) -> bool {
        self.inbox.current(self.generation) && !self.control.stop.load(Ordering::Acquire)
    }

    /// Hands a notice to the loop. A full queue is a burst of keys (one long
    /// insert is a key per character): wait for the loop to take some, until
    /// the screen stops.
    fn notice(&self, mut notice: Notice) -> bool {
        loop {
            match self.send.try_send(notice) {
                Ok(()) => {
                    (self.notify)();
                    return true;
                }
                Err(TrySendError::Full(back)) if self.active() => {
                    notice = back;
                    (self.notify)();
                    thread::sleep(NOTICE_RETRY);
                }
                Err(_) => return false,
            }
        }
    }

    fn run(&self, terminal: Transport, frames: frames::Frames, title: String) -> Result<(), tern_sdk::Error> {
        if !self.active() {
            return Ok(());
        }
        // TERN_TSP_RECORD belongs to the local terminal, not the browser.
        let Some(mut session) = Session::with_terminal(frames::Counted::new(terminal, frames.clone()), super::options().record(None))? else {
            return Ok(());
        };
        let sf = session.open(SurfaceOptions::inline().title(title).role(screen_role!(true, "session")))?;
        session.stylesheet(sf, "collab", Some(super::SHEET))?;
        let logo = super::logo_blob(&mut session);
        let surface = session.surface_id(sf).to_owned();
        let caps = session.caps();
        let credits = u64::from(caps.credits);
        if !self.notice(Notice::Opened(Opened {
            surface: surface.clone(),
            no_tray: !caps.has_feature("tray"),
            hour12: caps.hour12,
            pace: caps.has_feature("pace"),
            cols: caps.cols,
            cell_width: caps.cell.as_ref().map(|cell| cell.w),
            logo,
        })) {
            return Ok(());
        }
        let mut grant = true;
        let mut ack = 0;
        let mut watch = frames::Watch::default();
        let mut visible = true;
        while self.active() {
            while let Ok(command) = self.receive.try_recv() {
                if !self.active() {
                    return Ok(());
                }
                match command {
                    Command::Scene(scene) => {
                        let Scene { view, shot, focus, reveal } = *scene;
                        if let Some(shot) = shot {
                            session.blob(shot, Some("image/png"))?;
                        }
                        watch.rendering(frames.seen(&surface));
                        session.render(sf, view)?;
                        watch.rendered(frames.seen(&surface));
                        if let Some(target) = reveal {
                            session.reveal(sf, &target, RevealAt::Start)?;
                        }
                        if let Some(target) = focus {
                            session.focus(sf, Some(&target))?;
                        }
                        grant = true;
                    }
                    Command::Raw(bytes) => session.write_raw(bytes.as_bytes())?,
                    Command::Scroll(target, by) => session.scroll(sf, &target, by)?,
                    Command::Close(view) => {
                        let until = Instant::now() + CLOSE_WAIT / 2;
                        while self.active() && frames.seen(&surface).is_some_and(|s| s.written.saturating_sub(s.acked) >= credits) {
                            let left = until.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                return session.close();
                            }
                            drop(session.next(Some(left))?);
                        }
                        if !self.active() {
                            return session.close();
                        }
                        session.render(sf, *view)?;
                        return session.close();
                    }
                }
            }
            let seen = frames.seen(&surface);
            if seen.is_some_and(|seen| seen.acked > ack) {
                ack = seen.map_or(0, |s| s.acked);
                (self.notify)();
            }
            if grant && frames.tracking() && seen.map_or(0, |s| s.written.saturating_sub(s.acked)) < credits {
                grant = false;
                self.control.ready.store(true, Ordering::Release);
                (self.notify)();
            }
            watch.check(seen, Instant::now(), visible);
            let wait = watch.due(seen, visible).map_or(Duration::from_secs(30), |d| d.saturating_duration_since(Instant::now()));
            if let Some(input) = session.next(Some(wait))? {
                match &input {
                    Input::Event(super::Event::Gone(_)) if !session.is_open(sf) => break,
                    Input::Event(super::Event::Visible(event)) => visible = event.visible,
                    Input::Event(super::Event::Resize(event)) => visible = event.visible.unwrap_or(visible),
                    _ => {}
                }
                let caps = session.caps();
                let acked = frames.seen(&surface).map(|seen| seen.acked);
                if !self.notice(Notice::Input { input: Box::new(input), cols: caps.cols, cell_width: caps.cell.as_ref().map(|cell| cell.w), acked }) {
                    break;
                }
            }
        }
        session.close()
    }
}

/// The project's folder. The page takes its title from `name`, the person's
/// `/rename` name, else from `project`, the folder's.
fn folder(root: &Path, name: Option<&str>) -> Node<Msg> {
    let path = root.display().to_string();
    let mut folder = ui::seg(path.clone())
        .key("folder")
        .prop("role", "collab.project-folder")
        .prop("icon", "folder")
        .prop("priority", -1)
        .prop("max", serde_json::json!({"w": "28ch"}))
        .prop("title", format!("Copy path: {path}"))
        .on_click(Msg::CopyProjectPath);
    if let Some(project) = crate::web::project_name(root) {
        folder = folder.prop("project", project);
    }
    if let Some(name) = name.and_then(crate::text::given_name) {
        folder = folder.prop("name", name);
    }
    folder.into()
}

/// The main-loop half of the browser screen. It owns only display state;
/// the worker routes input using the tree that it actually sent.
pub(super) struct Browser {
    inbox: WebScreenInbox,
    notify: Wake,
    root: PathBuf,
    /// The `/rename` name that `bar` has.
    named: Option<String>,
    /// The browser's project folder in the composer bar.
    bar: [Node<Msg>; 1],
    worker: Option<Worker>,
    state: ScreenState,
    /// Keep Tern's clock preference when its pane closes or the tab reloads.
    tern_hour12: Option<bool>,
    surface: String,
    visible: bool,
    dirty: bool,
    last_ack: u64,
    scanned: usize,
    /// The images this tab still gets, the next one first.
    shots: VecDeque<String>,
    /// The next image goes after the tab acked this frame: the first scene,
    /// or the one with the last image.
    shot_after: u64,
    caret: Option<&'static str>,
    reveal: Option<u64>,
    /// The shared part of the tab's last OSC 7501 status: empty for a new tab.
    status: String,
    /// The Web-only part: working, quiet, the person's wait count and the
    /// last event told.
    status_flags: (bool, bool, usize, u64),
    /// When the person last pressed or typed in this tab.
    pressed_at: Option<Instant>,
    /// Whether the page is shown and has the focus. None until it says so:
    /// a page from before this field never does.
    here: Option<bool>,
}

impl Browser {
    pub(super) fn new(inbox: WebScreenInbox, notify: Wake, root: &Path, tern_hour12: Option<bool>) -> Self {
        inbox.notify(Some(notify.clone()));
        Self {
            inbox,
            notify,
            root: root.to_owned(),
            named: None,
            bar: [folder(root, None)],
            worker: None,
            state: ScreenState::default(),
            tern_hour12,
            surface: String::new(),
            visible: false,
            dirty: false,
            last_ack: 0,
            scanned: 0,
            shots: VecDeque::new(),
            shot_after: 1,
            caret: None,
            reveal: None,
            status: String::new(),
            status_flags: (false, false, 0, 0),
            pressed_at: None,
            here: None,
        }
    }

    /// A tab is connected, whether it shows the surface or not.
    pub(super) fn connected(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| worker.current(&self.inbox) && !worker.ended())
    }

    /// Sends collab's OSC 7501 `record` to the tab when it changed, at
    /// once, frame or no frame. With `quiet` the person sees it in Tern:
    /// the copy says so, and the page counts it seen without a notice.
    pub(super) fn status(&mut self, app: &mut App, record: &str, quiet: bool) {
        let Some(worker) = self.worker.as_ref().filter(|_| self.connected()) else { return };
        let body = record.strip_suffix("\x1b\\").unwrap_or(record);
        let working = app.agents.iter().any(crate::runtime::hub::MemberState::is_busy);
        let waiting = app.person_wait_count().min(99);
        let (head, message) = fitted(body, ":event=1234567890123:working=1:waiting=99:quiet=1".len());
        // the page notifies once for each event, whatever the text says later
        let event = app.news.event;
        let flags = (working, quiet, waiting, event);
        if self.status_flags == flags && self.status.strip_prefix(head) == Some(message) {
            return;
        }
        self.status_flags = flags;
        self.status.clear();
        self.status.push_str(head);
        self.status.push_str(message);
        let event = if event == 0 { String::new() } else { format!(":event={event}") };
        worker.send(Command::Raw(format!("{}{event}:working={}:waiting={waiting}{}", self.status, u8::from(working), status_tail(quiet))));
    }

    /// Sends a one-time record (all members are idle) to a connected tab,
    /// with `quiet` as [`Self::status`] takes it. A tab that connects
    /// later never gets it.
    pub(super) fn once(&self, record: &str, quiet: bool) {
        if let Some(worker) = self.worker.as_ref().filter(|_| self.connected()) {
            let body = record.strip_suffix("\x1b\\").unwrap_or(record);
            let (head, message) = fitted(body, ":quiet=1".len());
            worker.send(Command::Raw([head, message, status_tail(quiet)].concat()));
        }
    }

    /// The person sees collab's status in Tern: Tern shows the surface
    /// and their last press or keystroke was there, not in this tab.
    pub(super) fn quiet(&self, tern_shown: bool, tern_pressed_at: Option<Instant>) -> bool {
        tern_shown && tern_pressed_at >= self.pressed_at
    }

    pub(super) fn visible(&self) -> bool {
        self.visible && self.worker.as_ref().is_some_and(|worker| worker.current(&self.inbox) && !worker.ended())
    }

    /// The person is at the page. An older page says only whether it is shown.
    fn here(&self) -> bool {
        self.connected() && self.here.unwrap_or(self.visible)
    }

    pub(super) fn wants_ticks(&self) -> bool {
        self.visible() && self.worker.as_ref().is_some_and(|worker| worker.control.ready.load(Ordering::Acquire))
    }

    pub(super) fn next(&self) -> Option<Instant> {
        self.state.replies.next()
    }

    pub(super) fn background_open(&self) -> bool {
        self.state.background.open && self.connected()
    }

    fn disconnect(&mut self) {
        self.worker = None;
        self.visible = false;
        self.state.background.close();
        self.state.performance.close();
    }

    pub(super) fn hidden_interval(&mut self, group_visible: bool, first_hidden: Option<u64>) {
        if !self.visible() {
            if group_visible {
                self.state.hidden_from = None;
            } else if let Some(first) = first_hidden {
                self.state.hidden_from.get_or_insert(first);
            }
        }
    }

    pub(super) fn update(&mut self, app: &mut App) -> bool {
        if self.worker.as_ref().is_some_and(|worker| !worker.current(&self.inbox)) {
            self.disconnect();
        }
        if self.worker.is_none()
            && let Some(worker) = self.inbox.take(app.surface.title.clone(), self.notify.clone())
        {
            self.state = ScreenState { browser: true, wire: worker.frames.clone(), web_notices_from: app.next_entry_serial.into(), ..Default::default() };
            self.worker = Some(worker);
            self.last_ack = 0;
            self.scanned = 0;
            self.shots.clear();
            self.shot_after = 1;
            self.caret = app.window_field().or_else(|| Some(app.editor_focus()));
            self.reveal = None;
            self.status.clear();
            self.here = None;
        }
        let Some(worker) = &self.worker else { return false };
        let mut changed = false;
        std::mem::swap(&mut app.surface.screen, &mut self.state);
        // The queue and this batch are bounded. Recheck generation for each
        // input: an authenticated tab can replace this one during dispatch.
        for _ in 0..32 {
            if app.quit || !worker.current(&self.inbox) {
                break;
            }
            match worker.notices.try_recv() {
                Ok(Notice::Opened(open)) => {
                    self.surface = open.surface;
                    app.surface.no_tray = open.no_tray;
                    app.surface.hour12 = self.tern_hour12.unwrap_or(open.hour12);
                    app.surface.pace = open.pace;
                    app.surface.cols = open.cols;
                    app.surface.web_cell_width = open.cell_width;
                    app.surface.logo = open.logo;
                    self.visible = true;
                    self.dirty = true;
                }
                Ok(Notice::Input { input, cols, cell_width, acked }) => {
                    if !worker.current(&self.inbox) {
                        break;
                    }
                    if let Input::Event(super::Event::Unknown(raw)) = &*input
                        && raw.get("ev").and_then(serde_json::Value::as_str) == Some("here")
                    {
                        self.here = raw.get("here").and_then(serde_json::Value::as_bool);
                        continue;
                    }
                    if let Some(new) = app.surface.typed.take(&input) {
                        self.dirty |= new;
                        continue;
                    }
                    Self::ack(app, &self.surface, &mut self.last_ack);
                    // The page sends the day on its own: not the person's press.
                    let pressed = frames::shown_by(&input) && !matches!(&*input, Input::Msg(Msg::PerformanceDay(_), _));
                    if pressed {
                        self.pressed_at = Some(Instant::now());
                    }
                    if pressed && !self.visible {
                        app.surface.hidden_from = None;
                        app.surface.hidden = false;
                        self.visible = true;
                    }
                    if let Input::Msg(msg, _) = &*input
                        && let Some(name) = super::button(msg)
                    {
                        app.used(&name);
                    }
                    app.surface.cols = cols;
                    app.surface.web_cell_width = cell_width;
                    app.surface.input_acked = acked;
                    let previous = app.window_field();
                    let usage_open = matches!(app.panel, Some((super::Panel::Spend, _)));
                    let fx = app.tsp_input(*input, &self.surface, &mut self.visible);
                    if usage_open && !matches!(app.panel, Some((super::Panel::Spend, _))) {
                        app.surface.performance.close();
                    }
                    if let Some(copy) = fx.copy {
                        worker.send(Command::Raw(copy));
                    }
                    if let Some((target, by)) = fx.scroll {
                        worker.send(Command::Scroll(target, by));
                    }
                    let field = app.window_field().filter(|field| Some(*field) != previous);
                    self.caret = field.or(fx.caret).or(self.caret);
                    self.reveal = fx.reveal.or(self.reveal);
                    changed = true;
                }
                Err(_) => break,
            }
        }
        Self::ack(app, &self.surface, &mut self.last_ack);
        let open = matches!(app.panel, Some((super::Panel::Spend, _)));
        let revision = app.surface.performance_revision;
        let stop = app.surface.performance_stop;
        changed |= app.surface.performance.tick(open, revision, stop, &app.hub, &app.opts.human, &self.notify);
        std::mem::swap(&mut app.surface.screen, &mut self.state);
        self.dirty |= self.wants_ticks() && self.shot_due();
        if worker.ended() {
            self.disconnect();
        }
        changed
    }

    fn ack(app: &mut App, surface: &str, last_ack: &mut u64) {
        let seen = app.surface.wire.seen(surface);
        if let Some(seen) = seen {
            app.surface.replies.written(seen.written, seen.written_at);
            if seen.acked > *last_ack
                && let Some(at) = seen.acked_at
            {
                *last_ack = seen.acked;
                app.ack_decisions(seen.acked, at);
            }
        }
    }

    pub(super) fn draw(&mut self, app: &mut App, dirty: bool, now: Instant) -> bool {
        self.dirty |= dirty | self.state.replies.tick(now);
        if !self.dirty || self.state.typed.open || !self.visible() || !self.worker.as_ref().is_some_and(Worker::take_credit) {
            return false;
        }
        self.dirty = false;
        if self.named != app.opts.name {
            self.named.clone_from(&app.opts.name);
            self.bar = [folder(&self.root, self.named.as_deref())];
        }
        // An image is an extra: the scene goes first, then one image at a time.
        let shot_due = self.shot_due();
        std::mem::swap(&mut app.surface.screen, &mut self.state);
        self.caret = app.open_returned(None).or(self.caret);
        self.caret = app.check_caret(self.caret);
        self.line_up_shots(app);
        let shot = if shot_due { self.next_shot(app) } else { None };
        let before = app.surface.wire.seen(&self.surface);
        if shot.is_some() {
            self.shot_after = before.map_or(1, |seen| seen.written + 1);
        }
        let view = app.view_for_web(before, now, &self.bar);
        app.note_background_rows(&view);
        app.surface.replies.submitted(Instant::now(), Some(before.map_or(1, |s| s.written + 1)));
        let mut reveal = None;
        if !app.close_screen.confirming {
            let inbox = app.inbox_search_reveal();
            if inbox.is_some() {
                self.caret = Some(super::REPLY);
            }
            let conversation = app.conversation_reveal();
            reveal = inbox.or(conversation).or_else(|| self.reveal.take().and_then(|serial| app.reveal_target(serial)));
        }
        let focus = self.caret.take().map(|id| {
            app.surface.check_keys = id == super::CHECK_FIELD;
            app.focus_node(id).into_owned()
        });
        std::mem::swap(&mut app.surface.screen, &mut self.state);
        if let Some(worker) = self.worker.as_ref().filter(|worker| worker.current(&self.inbox)) {
            worker.send(Command::Scene(Box::new(Scene { view, shot, reveal, focus })))
        } else {
            false
        }
    }

    /// The page gets one frame for the whole close: it names no step.
    pub(super) fn closing(&mut self, app: &App, members: usize) {
        if let Some(worker) = self.worker.as_ref().filter(|worker| worker.current(&self.inbox) && worker.take_credit()) {
            let view = app.closing_view(self.state.logo.as_ref(), format!("{}…", stopping(members)), false);
            worker.send(Command::Scene(Box::new(Scene { view, shot: None, reveal: None, focus: None })));
        }
    }

    pub(super) fn close(mut self, app: &App, result: &io::Result<()>) {
        if let Some(worker) = self.worker.as_mut().filter(|worker| worker.current(&self.inbox)) {
            let problem = Problem::of(&app.close_screen.steps, result, &app.paths.data);
            worker.close(app.closed_view(self.state.logo.as_ref(), problem.as_ref(), Vec::new()));
        }
    }

    /// An image is in line, and the tab has the first scene and the last image.
    fn shot_due(&self) -> bool {
        !self.shots.is_empty() && self.state.wire.seen(&self.surface).is_some_and(|seen| seen.acked >= self.shot_after)
    }

    /// Puts the images of new done cards in line, the newest first. Keep the
    /// load bounded even when many cards arrive together. An image that does
    /// not fit keeps the card's normal fallback.
    fn line_up_shots(&mut self, app: &mut App) {
        let mut left = SHOTS_BYTES;
        let new = app.entries.len().checked_sub(self.scanned).unwrap_or(app.entries.len());
        self.scanned = app.entries.len();
        let mut line = Vec::new();
        for path in app.entries.iter().rev().take(new.min(super::SHOWN)).filter_map(super::shot_of) {
            if app.surface.shots.contains_key(path) {
                continue;
            }
            // None until the tab has the image: the card draws without it.
            app.surface.shots.insert(path.to_owned(), None);
            let size = std::fs::metadata(path).map_or(u64::MAX, |file| file.len());
            if size <= SHOT_BYTES.min(left) {
                left -= size;
                line.push(path.to_owned());
            }
        }
        for path in line.into_iter().rev() {
            self.shots.push_front(path);
        }
    }

    /// The next image, for the scene that shows it in its card.
    fn next_shot(&mut self, app: &mut App) -> Option<Vec<u8>> {
        use std::io::Read;
        while let Some(path) = self.shots.pop_front() {
            let read = || {
                let mut bytes = Vec::new();
                std::fs::File::open(&path).ok()?.take(SHOT_BYTES + 1).read_to_end(&mut bytes).ok()?;
                let (w, h) = super::png_size(&bytes).filter(|_| bytes.len() as u64 <= SHOT_BYTES)?;
                let (w, h) = super::shot_preview_size(w, h);
                Some(((tern_sdk::wire::blob_id(&bytes), w, h), bytes))
            };
            if let Some((shot, bytes)) = read() {
                app.surface.shots.insert(path, Some(shot));
                return Some(bytes);
            }
        }
        None
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.inbox.notify(None);
    }
}

#[cfg(test)]
mod tests;
