//! The Tern Inbox block. Only the main App owns rows, selection and actions.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{SyncSender, TryRecvError, TrySendError},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{inbox, *};
use crate::runtime::ipc::{self, Stream};
use crate::runtime::{inbox as wire, server::Server};

const WINDOW: usize = 16;
const INCOMING: usize = 16;
const MAX_FRAME: usize = 256 * 1024;
const COMMAND: &str = "inbox-pane";
pub(in crate::tui) const REOPEN: &str = "inbox.reopen";

pub(super) fn take_reopen(path: &Path) -> bool {
    let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    std::fs::remove_file(path).is_ok() && age.is_some_and(|age| age < Duration::from_secs(120))
}

/// The public CLI never starts a group or opens a store in this mode.
pub fn child(path: &Path) -> io::Result<()> {
    let id = parent_id().ok_or_else(|| io::Error::other("Not in a Tern block."))?;
    let interrupt = crate::mcp::stdio::Interrupt::catch();
    let stop = interrupt.flag();
    let result = child_loop(path, stop);
    // A successful exit can still leave an exited block in Tern's list.
    stop.store(false, Ordering::Release);
    let _ = control(["close", &id.to_string()], &|| stop.load(Ordering::Acquire));
    result
}

fn child_loop(path: &Path, stop: &AtomicBool) -> io::Result<()> {
    let mut s: Session<Ui> = Session::connect(super::options()).map_err(io::Error::other)?.ok_or_else(|| io::Error::other("Tern's surface is unavailable."))?;
    let socket = wire::connect(path, stop)?;
    let link = Link::<Click, Frame>::start(socket, s.waker())?;
    let sf = s.open(SurfaceOptions::inline().title("My messages").role("collab.inbox.block")).map_err(io::Error::other)?;
    // collab's own sheet too: a conversation reads as the popup's does
    s.stylesheet(sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
    s.stylesheet(sf, "collab-inbox", Some(inbox::SHEET)).map_err(io::Error::other)?;
    let mut block = Helper::default();
    while !stop.load(Ordering::Acquire) {
        let mut opened = false;
        let mut next = false;
        loop {
            match link.recv.try_recv() {
                Ok(f) => {
                    opened |= block.frame(f);
                    next = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        let render = |s: &mut Session<Ui>, block: &Helper| match &block.frame {
            Some(f) => s.render(sf, f.view(block)).map_err(io::Error::other),
            None => Ok(()),
        };
        if next {
            render(&mut s, &block)?;
        }
        // a conversation opened: its composer takes the keys
        if opened && let Some(t) = block.conv() {
            s.focus(sf, Some(reply_id(&t.conv).as_str())).map_err(io::Error::other)?;
        }
        let timeout = if s.waker().is_some() { Duration::from_millis(200) } else { Duration::from_millis(30) };
        let click = match s.next(Some(timeout)) {
            Ok(Some(Input::Msg(Ui::Click(click), _))) => Some(click),
            Ok(Some(Input::Msg(Ui::Edit(from, to, text, cursor, len), _))) => {
                if block.edit(from, to, &text, cursor, len) {
                    render(&mut s, &block)?;
                }
                None
            }
            Ok(Some(Input::Msg(Ui::Send(conv, text), _))) => {
                let click = block.send(&conv, &text);
                render(&mut s, &block)?;
                click
            }
            Ok(Some(Input::Key(key))) if block.conv().is_some() => {
                let (changed, click) = block.compose(&key);
                if changed {
                    render(&mut s, &block)?;
                }
                click
            }
            Ok(Some(Input::Key(key))) => {
                let action = block.frame.as_ref().and_then(|f| f.key(&key));
                let hint = action.is_none();
                if block.hint != hint {
                    block.hint = hint;
                    render(&mut s, &block)?;
                }
                action
            }
            Ok(Some(Input::Event(Event::Gone(_)))) if !s.is_open(sf) => break,
            Err(tern_sdk::Error::InputClosed) => break,
            Err(e) => return Err(io::Error::other(e)),
            _ => None,
        };
        if let Some(click) = click
            && link.send.try_send(click).is_err()
        {
            break;
        }
    }
    Ok(())
}

pub(super) fn parent_id() -> Option<u64> {
    std::env::var("TERN_PANE").ok()?.parse().ok().filter(|n| *n != 0)
}

fn control<'a>(args: impl IntoIterator<Item = &'a str>, cancelled: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    let mut cmd = Command::new("tern");
    cmd.args(args).stderr(Stdio::null());
    let until = Instant::now() + Duration::from_secs(2);
    let (bytes, done) = crate::harness::run_command_polling(&mut cmd, &|| cancelled() || Instant::now() >= until, Duration::from_millis(5)).ok()??;
    done.success().then_some(bytes)
}

#[derive(Clone)]
struct CommandCut {
    counter: Arc<AtomicU64>,
    before: u64,
}

impl CommandCut {
    fn start(counter: &Arc<AtomicU64>) -> Self {
        Self { counter: counter.clone(), before: counter.load(Ordering::Acquire) }
    }

    fn cancelled(&self) -> bool {
        self.counter.load(Ordering::Acquire) != self.before
    }
}

#[derive(Deserialize)]
struct Split {
    block: u64,
}

struct Launch {
    parent: u64,
    executable: PathBuf,
    permit: PathBuf,
}

impl Launch {
    fn open(&self, cancelled: &dyn Fn() -> bool) -> Option<u64> {
        let output =
            control(["split", &self.parent.to_string(), "right", "--json", "--", self.executable.to_str()?, COMMAND, self.permit.to_str()?], cancelled)?;
        let split: Split = serde_json::from_slice(&output).ok()?;
        (split.block != 0 && split.block != self.parent).then_some(split.block)
    }

    fn close(&self, id: u64, cancelled: &dyn Fn() -> bool) {
        let id = id.to_string();
        let Some(json) = control(["process", &id, "--json"], cancelled) else { return };
        if self.owns(&json) {
            let _ = control(["close", &id], cancelled);
        }
    }

    fn owns(&self, json: &[u8]) -> bool {
        // Another program can now be in this pane. Only our exact command
        // with its unique permit identifies the process we started.
        let Ok(proc) = serde_json::from_slice::<serde_json::Value>(json) else { return false };
        let Some(argv) = proc.pointer("/foreground/argv").and_then(serde_json::Value::as_array) else { return false };
        argv.iter().map(serde_json::Value::as_str).eq([self.executable.to_str(), Some(COMMAND), self.permit.to_str()])
    }
}

/// Own the split even before the invitation succeeds. A dropped response,
/// refusal or shutdown all tidy up the same verified block off the UI loop.
struct Block {
    launch: Option<Launch>,
    id: u64,
    stop: Arc<AtomicU64>,
}

impl Drop for Block {
    fn drop(&mut self) {
        if let Some(launch) = self.launch.take() {
            let id = self.id;
            let stop = CommandCut::start(&self.stop);
            thread::spawn(move || launch.close(id, &|| stop.cancelled()));
        }
    }
}

struct Opening {
    invite: wire::Invitation,
    result: Receiver<Result<Block, &'static str>>,
    cancel: Arc<AtomicBool>,
    stop: CommandCut,
    split: Option<Block>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Open {
    link: Link<Frame, Click>,
    _block: Block,
    routes: Routes,
}

/// None in a non-Tern terminal. A block remains a second surface, not a
/// panel in the main view. No worker calls App or drives its keys.
#[derive(Default)]
pub(super) struct Pane {
    opening: Option<Opening>,
    open: Option<Open>,
    reason: Option<String>,
}

impl Pane {
    pub(super) fn active(&self) -> bool {
        self.open.is_some()
    }

    pub(super) fn waiting(&self) -> bool {
        self.opening.is_some()
    }

    pub(super) fn launch(&mut self, app: &mut App, server: Option<&Server>, wake: Option<tern_sdk::Waker>) {
        if self.active() || self.waiting() {
            return;
        }
        let start = || {
            let parent = parent_id().ok_or("Tern did not identify this block")?;
            let executable = crate::platform::paths::exe().map_err(|_| "the collab executable is unavailable")?;
            let invite = server.ok_or("the group is closing")?.invite_inbox().map_err(|_| "could not create the local invitation")?;
            let launch = Launch { parent, executable, permit: invite.path().to_owned() };
            let (done, result) = mpsc::sync_channel(1);
            let cancel = Arc::new(AtomicBool::new(false));
            let stopped = cancel.clone();
            let stop = CommandCut::start(&app.surface.inbox_stop);
            let running = stop.clone();
            thread::spawn(move || {
                let res = launch
                    .open(&|| stopped.load(Ordering::Acquire) || running.cancelled())
                    .map(|id| Block { launch: Some(launch), id, stop: running.counter })
                    .ok_or("Tern could not split this block");
                let _ = done.try_send(res);
                if let Some(w) = wake {
                    w.wake();
                }
            });
            Ok(Opening { invite, result, cancel, stop, split: None })
        };
        match start() {
            Ok(opening) => self.opening = Some(opening),
            Err(reason) => self.fallback(app, reason),
        }
    }

    fn fallback(&mut self, app: &mut App, reason: &str) {
        if self.reason.as_deref() != Some(reason) {
            app.info(format!("Could not open My messages beside collab: {reason}."));
            self.reason = Some(reason.to_owned());
        }
        if !matches!(app.panel, Some((Panel::Inbox, _))) {
            app.panel = Some((Panel::Inbox, 0));
        }
    }

    pub(super) fn close(&mut self, app: &mut App, hide: bool) {
        self.opening = None;
        self.open = None;
        if hide {
            app.hide_side(true);
        }
    }

    pub(super) fn focus_main(&self, app: &App) {
        if let Some(parent) = parent_id() {
            let stop = CommandCut::start(&app.surface.inbox_stop);
            thread::spawn(move || {
                let _ = control(["focus", &parent.to_string()], &|| stop.cancelled());
            });
        }
    }

    /// Run on the Tern loop after the group's events. There is no socket
    /// read, command wait or transcript walk on an unchanged frame.
    pub(super) fn poll(&mut self, app: &mut App, wake: Option<tern_sdk::Waker>) -> (bool, Effect) {
        let mut changed = false;
        let mut effect = Effect::default();
        if let Some(opening) = &mut self.opening {
            let connected = (|| {
                if opening.stop.cancelled() {
                    return Err("opening the block was stopped".to_owned());
                }
                if opening.split.is_none() {
                    match opening.result.try_recv() {
                        Ok(res) => opening.split = Some(res?),
                        Err(TryRecvError::Empty) => return Ok(None),
                        Err(_) => return Err("Tern did not return a block".to_owned()),
                    }
                }
                let Some(socket) = opening.invite.try_accept().map_err(|err| err.to_string())? else { return Ok(None) };
                let link = Link::start(socket, wake).map_err(|_| "could not connect the local block".to_owned())?;
                let Some(block) = opening.split.take() else { return Err("Tern did not return a block".into()) };
                Ok(Some(Open { link, _block: block, routes: Routes::default() }))
            })();
            match connected {
                Ok(Some(open)) => {
                    self.opening = None;
                    self.open = Some(open);
                    self.reason = None;
                    app.hide_side(false);
                    if matches!(app.panel, Some((Panel::Inbox, _))) {
                        app.panel = None;
                    }
                    changed = true;
                }
                Ok(None) => {}
                Err(reason) => {
                    self.opening = None;
                    self.fallback(app, reason.trim_end_matches('.'));
                    changed = true;
                }
            }
        }
        for _ in 0..INCOMING {
            let Some(open) = &mut self.open else { break };
            match open.link.recv.try_recv() {
                Ok(click) => match click.action {
                    Action::Hide => {
                        self.close(app, true);
                        changed = true;
                        break;
                    }
                    Action::Return => effect.caret = Some(app.editor_focus()),
                    Action::Send { seq, to, text } => {
                        let refused = open.routes.send(app, click.epoch, to, &text);
                        open.routes.ack(seq, refused);
                        changed = true;
                    }
                    _ => {
                        let goto = matches!(click.action, Action::Goto);
                        if let Some(m) = open.routes.route(app, click) {
                            let fx = app.on_msg(m);
                            // the stream shows the post: the keys go there
                            if goto {
                                effect.caret = Some(app.editor_focus());
                            }
                            effect.caret = fx.caret.or(effect.caret);
                            effect.reveal = fx.reveal.or(effect.reveal);
                            effect.copy = fx.copy.or(effect.copy);
                            changed = true;
                        }
                    }
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.close(app, true);
                    changed = true;
                    break;
                }
            }
        }
        if let Some(open) = &mut self.open {
            open.routes.update(app);
            if let Some(frame) = open.routes.pending.then_some(open.routes.frame.as_ref()).flatten() {
                match open.link.send.try_send(frame.clone()) {
                    Ok(()) => open.routes.pending = false,
                    Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Disconnected(_)) => {
                        self.close(app, true);
                        changed = true;
                    }
                }
            }
        }
        (changed, effect)
    }

    pub(super) fn key(&mut self, app: &mut App, key: KeyEvent) -> Option<Effect> {
        if !app.mailbox.keys {
            return None;
        }
        let open = self.open.as_mut()?;
        open.routes.update(app);
        let action = match key.code {
            KeyCode::Up => Action::Step(-1),
            KeyCode::Down => Action::Step(1),
            KeyCode::Enter => Action::Open,
            KeyCode::Esc if open.routes.reading.is_some() => Action::Back,
            KeyCode::Tab => Action::Tab(!app.inbox_waiting_tab()),
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => Action::Done,
            _ => {
                app.mailbox.keys = false;
                return None;
            }
        };
        Some(open.routes.route(app, Click { epoch: open.routes.epoch, action }).map(|m| app.on_msg(m)).unwrap_or_default())
    }

    pub(super) fn age_wait(&self) -> Option<Duration> {
        let at = chrono::DateTime::from_timestamp(self.open.as_ref()?.routes.next_age?, 0)?;
        Some((at - chrono::Utc::now()).to_std().unwrap_or_default())
    }

    #[cfg(all(test, unix))]
    pub(super) fn test_connection() -> (Self, impl Drop) {
        Self::test_pair()
    }

    #[cfg(all(test, unix))]
    fn test_pair() -> (Self, Link<Click, Frame>) {
        let (main, helper) = Stream::pair().unwrap();
        let helper = Link::<Click, Frame>::start(helper, None).unwrap();
        let open = Open {
            link: Link::start(main, None).unwrap(),
            _block: Block { launch: None, id: 2, stop: Arc::new(AtomicU64::new(0)) },
            routes: Routes::default(),
        };
        (Self { open: Some(open), ..Self::default() }, helper)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct RowView {
    category: inbox::Category,
    unread: bool,
    title: String,
    who: String,
    time: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Frame {
    epoch: u64,
    waiting: bool,
    waits: usize,
    infos: usize,
    body: Body,
    /// The answer to the block's last reply.
    ack: Option<Ack>,
}

/// What the block shows: the list, or one row's conversation.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
enum Body {
    List { first: usize, total: usize, picked: Option<usize>, rows: Vec<RowView> },
    Thread(ThreadView),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct ThreadView {
    /// Which conversation: the block keeps a draft for each.
    conv: String,
    subject: String,
    /// The post a reply answers and its author; none when the row takes
    /// no reply (a failure, an ask).
    to: Option<(i64, String)>,
    /// The posts before and after those carried, which a frame has no
    /// room for.
    earlier: usize,
    later: usize,
    posts: Vec<PostView>,
    buttons: Vec<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct PostView {
    key: usize,
    who: String,
    mine: bool,
    time: String,
    body: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Ack {
    seq: u64,
    /// Why the reply was not sent; none when it was.
    refused: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Click {
    epoch: u64,
    action: Action,
}

#[derive(Clone, Serialize, Deserialize)]
enum Action {
    Pick(usize),
    Tab(bool),
    Step(i8),
    Page(i8),
    Button(usize),
    Open,
    Done,
    Hide,
    Return,
    Back,
    /// Show the posts before (true) or after those shown.
    Older(bool),
    Goto,
    Send {
        seq: u64,
        to: i64,
        text: String,
    },
}

/// How much of one post the block shows.
const POST_BYTES: usize = 32 * 1024;
/// How much of a conversation one frame carries, under MAX_FRAME.
const THREAD_BYTES: usize = 192 * 1024;
/// The longest reply the block sends.
const REPLY_BYTES: usize = 32 * 1024;
const CUT: &str = "\n\n*Cut at 32 KB. Show in stream shows all of it.*";
const CHANGED: &str = "The conversation changed; read it and send again.";
const TOO_LONG: &str = "The reply is over 32 KB. Shorten it.";
/// A button that goes on in the collab block, as its label ends.
const ELSEWHERE: &str = " ↗";

/// Have no route from the wire to an arbitrary `Msg`. Button numbers are
/// meaningful only in the frame in which the main App offered them.
/// What a frame was built from: the rows, the tab, the pick, the row read
/// and its page.
type FrameKey = (Rc<inbox::Rows>, Option<bool>, Option<inbox::RowId>, Option<inbox::RowId>, Page);

/// Which posts of the conversation a frame carries, as many as fit: the
/// newest, those before post `To(n)`, or those from post `From(n)`. A page
/// begins where the one paged from ends, so none is passed over.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Page {
    #[default]
    Newest,
    To(usize),
    From(usize),
}

/// The open conversation's posts as the block shows them, each with its
/// size on the wire: a post is built once, not again when another row or
/// another post changes.
#[derive(Default)]
struct Posts {
    /// The entries they are, their post ids, whether they are a failure,
    /// and the clock's form.
    key: (Vec<usize>, Vec<i64>, bool, bool),
    posts: Vec<(PostView, usize)>,
}

#[derive(Default)]
struct Routes {
    key: Option<FrameKey>,
    epoch: u64,
    buttons: Vec<Msg>,
    frame: Option<Frame>,
    pending: bool,
    next_age: Option<i64>,
    /// The row whose conversation the block shows.
    reading: Option<inbox::RowId>,
    /// Its posts in sight, and all of them built.
    page: Page,
    posts: Posts,
    /// The post a reply answers now, and the entry the row is.
    to: Option<i64>,
    entry: Option<usize>,
    ack: Option<Ack>,
    /// The list's first row in sight.
    first: Option<usize>,
}

impl Routes {
    fn update(&mut self, app: &App) {
        self.update_at(app, chrono::Utc::now().timestamp());
    }

    fn update_at(&mut self, app: &App, now: i64) {
        let rows = app.inbox();
        if self
            .key
            .as_ref()
            .is_some_and(|(old, w, p, r, s)| Rc::ptr_eq(old, &rows) && (*w, *p, *r, *s) == (app.mailbox.tab, app.mailbox.pick, self.reading, self.page))
        {
            // only an age that turned changes an unchanged list
            if self.next_age.is_some_and(|at| now >= at)
                && let Some(f) = &mut self.frame
            {
                let (changed, next) = ages(app, &mut f.body, now);
                self.next_age = next;
                self.pending |= changed;
            }
            return;
        }
        // a row that went (the stream was cut) leaves the list in sight
        let row = self.reading.and_then(|id| rows.get(id));
        if row.is_none() {
            self.reading = None;
        }
        let (body, buttons) = match row {
            Some(r) => self.thread(app, r),
            None => {
                self.to = None;
                (Some(self.list(app)), Vec::new())
            }
        };
        self.entry = row.map(|r| r.i);
        let (waits, infos) = (rows.waiting(), rows.len() - rows.waiting());
        let next = (app.inbox_waiting_tab(), waits, infos);
        self.key = Some((rows, app.mailbox.tab, app.mailbox.pick, self.reading, self.page));
        // the same labels in the same view act the same
        self.buttons = buttons;
        // the conversation in sight is as shown
        let Some(mut body) = body else { return };
        self.next_age = ages(app, &mut body, now).1;
        // a post to another row changes nothing in sight: no frame goes; a
        // conversation shows no tab counts, and Back draws them anew
        if let Some(f) = &self.frame
            && f.body == body
            && (matches!(body, Body::Thread(_)) || (f.waiting, f.waits, f.infos) == next)
        {
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        self.frame = Some(Frame { epoch: self.epoch, waiting: next.0, waits, infos, body, ack: self.ack.clone() });
        self.pending = true;
    }

    /// The tab's rows around the pick. The window moves only when the
    /// pick leaves it, so a click does not scroll the list.
    /// Back from a conversation, the list is where it was.
    fn list(&mut self, app: &App) -> Body {
        let (tab, picked) = app.side_tab();
        let at = picked.unwrap_or_default();
        let last = tab.len().saturating_sub(WINDOW);
        let first = match self.first {
            Some(first) if (first..first + WINDOW).contains(&at) => first.min(last),
            _ => at.saturating_sub(WINDOW / 2).min(last),
        };
        self.first = Some(first);
        Body::List {
            first,
            total: tab.len(),
            picked,
            rows: tab
                .iter()
                .skip(first)
                .take(WINDOW)
                .map(|r| RowView {
                    category: r.category,
                    unread: r.unread,
                    title: clip(&r.subject, 512),
                    who: clip(&r.tern_sender(), 512),
                    time: String::new(),
                })
                .collect(),
        }
    }

    /// Row `r`'s conversation, as the popup shows it, the newest posts a
    /// frame has room for; its buttons but Reply and Open, which the
    /// block's own composer and this view are. None for its body when the
    /// frame shows it as it is.
    fn thread(&mut self, app: &App, r: &inbox::Row) -> (Option<Body>, Vec<Msg>) {
        let ask = r.cause.is_some_and(|p| app.entries[p].text.starts_with("[ask] "));
        let failure = app.inbox_failure(r.i);
        let thread = if failure { vec![r.i] } else { app.thread(r.i) };
        // an entry's place moves when the stream is cut; its post id does not
        let ids: Vec<i64> = thread.iter().map(|&j| app.entries[j].post).collect();
        let key = (thread, ids, failure, app.surface.hour12);
        // a failure's text is what to do now, and an entry no post has no
        // id to know it by, so each is built each time
        if failure || key.1.contains(&0) || self.posts.key != key {
            let reuse = !failure && (self.posts.key.2, self.posts.key.3) == (key.2, key.3);
            let old = std::mem::take(&mut self.posts.posts);
            let mut built: HashMap<i64, (PostView, usize)> = self.posts.key.1.iter().copied().zip(old).filter(|(id, _)| reuse && *id > 0).collect();
            self.posts.posts = key
                .0
                .iter()
                .zip(&key.1)
                .map(|(&j, id)| {
                    let moved = |(mut p, size): (PostView, usize)| {
                        if p.key == j {
                            return (p, size);
                        }
                        p.key = j;
                        let size = json_len(&p) + 1;
                        (p, size)
                    };
                    built.remove(id).map(moved).unwrap_or_else(|| {
                        let e = &app.entries[j];
                        let (time, body) = if failure { (app.surface.clock(&e.at), app.open_row(r).0.to_string()) } else { app.conversation_entry(j) };
                        let mut p = PostView { key: j, who: e.who.clone(), mine: e.kind == Kind::Mine, time, body };
                        if p.body.len() > POST_BYTES {
                            p.body = clip(&p.body, POST_BYTES) + CUT;
                        }
                        // the Link bounds the JSON line, where `\` and `"` take two bytes
                        let size = json_len(&p) + 1;
                        (p, size)
                    })
                })
                .collect();
            self.posts.key = key;
        }
        let to = (!failure && !ask)
            .then(|| {
                let fixed = (r.waiting && r.category == inbox::Category::Question).then(|| r.cause.map(|c| app.entries[c].post)).flatten();
                app.reply_in(r.i, &self.posts.key.0, fixed)
            })
            .flatten()
            .map(|j| (app.entries[j].post, app.entries[j].who.clone()));
        self.to = to.as_ref().map(|(n, _)| *n);
        let (start, end) = self.window();
        let mut buttons = Vec::new();
        let mut labels = Vec::new();
        for (label, m) in &app.row_actions(r) {
            let label = match (*label, m) {
                ("Reply", _) => continue,
                ("Open", _) if !ask => continue,
                ("Open", _) => "Answer",
                (label, _) => label,
            };
            // what asks for more than a click goes on in the collab block
            let away = matches!(m, Msg::PlanBack(_) | Msg::Diff(_) | Msg::InboxAct(_)) || matches!(m, Msg::Review(_, v) if v == "back");
            labels.push(if away { format!("{label}{ELSEWHERE}") } else { label.to_owned() });
            buttons.push(m.clone());
        }
        let conv = match r.id {
            inbox::RowId::Post(n) => format!("p{n}"),
            inbox::RowId::Failed(m) => format!("f{m}"),
            inbox::RowId::Entry(i) => format!("e{i}"),
        };
        let (subject, later, shown) = (clip(&r.subject, 512), self.posts.posts.len() - end, &self.posts.posts[start..end]);
        if let Some(Frame { body: Body::Thread(t), .. }) = &self.frame
            && (&t.conv, &t.subject, &t.to, t.earlier, t.later, &t.buttons) == (&conv, &subject, &to, start, later, &labels)
            && t.posts.iter().eq(shown.iter().map(|(p, _)| p))
        {
            return (None, buttons);
        }
        let posts = shown.iter().map(|(p, _)| p.clone()).collect();
        (Some(Body::Thread(ThreadView { conv, subject, to, earlier: start, later, posts, buttons: labels })), buttons)
    }

    /// The posts of the page in sight, as many as a frame has room for.
    fn window(&self) -> (usize, usize) {
        let posts = &self.posts.posts;
        let n = posts.len();
        let fits = |size: &mut usize, k: usize, first: bool| {
            *size += posts[k].1;
            first || *size <= THREAD_BYTES
        };
        let mut size = 0;
        match self.page {
            Page::From(s) => {
                let start = s.min(n.saturating_sub(1));
                let mut end = start;
                while end < n && fits(&mut size, end, end == start) {
                    end += 1;
                }
                (start, end)
            }
            page => {
                let end = if let Page::To(e) = page { e.min(n) } else { n };
                let mut start = end;
                while start > 0 && fits(&mut size, start - 1, start == end) {
                    start -= 1;
                }
                (start, end)
            }
        }
    }

    /// A reply written in the block: sent to the post it was written to,
    /// in the frame `epoch` it was begun in, else refused with why, so the
    /// block keeps it. A post that could not be saved is refused too.
    fn send(&mut self, app: &mut App, epoch: u64, to: i64, text: &str) -> Option<String> {
        self.update(app);
        if text.len() > REPLY_BYTES {
            return Some(TOO_LONG.into());
        }
        if self.reading.is_none() || epoch != self.epoch || self.to != Some(to) {
            return Some(CHANGED.into());
        }
        app.recap.disarm();
        app.say(text, Some(to)).err().map(|e| format!("The reply was not sent: {e}"))
    }

    /// The answer to reply `seq`: it goes in the next frame, even one that
    /// has nothing else new.
    fn ack(&mut self, seq: u64, refused: Option<String>) {
        self.ack = Some(Ack { seq, refused });
        if let Some(f) = &mut self.frame {
            f.ack = self.ack.clone();
            self.pending = true;
        }
    }

    fn route(&mut self, app: &App, click: Click) -> Option<Msg> {
        self.update(app);
        // what names a row or a button by its place holds only in the
        // frame that drew it; Back, paging and the stream do not
        let placed = !matches!(click.action, Action::Back | Action::Older(_) | Action::Goto);
        if placed && click.epoch != self.epoch {
            self.pending = true;
            return None;
        }
        let (tab, selected) = app.side_tab();
        let selected = selected.and_then(|i| tab.get(i));
        let action = match click.action {
            Action::Pick(i) => {
                let shown = match &self.frame.as_ref()?.body {
                    Body::List { first, rows, .. } => (*first..first + rows.len()).contains(&i),
                    Body::Thread(_) => false,
                };
                // a row clicked opens its conversation here
                shown.then(|| {
                    self.open(&tab[i]);
                    Msg::InboxPick(tab[i].i)
                })
            }
            Action::Tab(waiting) => Some(Msg::InboxTab(waiting)),
            Action::Open => selected.map(|r| {
                self.open(r);
                Msg::InboxPick(r.i)
            }),
            Action::Back => {
                self.reading = None;
                None
            }
            Action::Older(back) => {
                // the next page begins where the one in sight ends
                if let Some(Body::Thread(t)) = self.frame.as_ref().map(|f| &f.body) {
                    match back {
                        true if t.earlier > 0 => self.page = Page::To(t.earlier),
                        false if t.later > 0 => self.page = Page::From(t.earlier + t.posts.len()),
                        _ => {}
                    }
                }
                None
            }
            Action::Goto => self.entry.map(Msg::Goto),
            Action::Done => match self.reading {
                Some(id) => app.inbox().get(id).filter(|r| r.waiting).map(|r| Msg::InboxDone(r.i)),
                None => selected.filter(|r| r.waiting).map(|r| Msg::InboxDone(r.i)),
            },
            Action::Button(i) => self.buttons.get(i).cloned(),
            Action::Step(n) | Action::Page(n) => {
                let (_, at) = app.side_tab();
                let at = at?.saturating_add_signed(n.signum() as isize * if matches!(click.action, Action::Page(_)) { WINDOW as isize } else { 1 });
                tab.get(at.min(tab.len().saturating_sub(1))).map(|r| Msg::InboxPick(r.i))
            }
            Action::Hide | Action::Return | Action::Send { .. } => None,
        };
        self.pending |= action.is_none();
        action
    }

    fn open(&mut self, r: &inbox::Row) {
        self.reading = Some(r.id);
        self.page = Page::Newest;
    }
}

/// The list's ages at `now`: whether one changed, and when the next turns.
/// The window is bounded; an age is a label, so it keeps the frame's
/// actions and epoch, and a click from before still holds.
fn ages(app: &App, body: &mut Body, now: i64) -> (bool, Option<i64>) {
    let Body::List { first, rows, .. } = body else { return (false, None) };
    let (tab, _) = app.side_tab();
    let (mut changed, mut next) = (false, None::<i64>);
    for (view, row) in rows.iter_mut().zip(tab.iter().skip(*first)) {
        let Some(then) = app.entries[row.i].timestamp else { continue };
        if let Some(at) = super::text::next_short_age(then, now) {
            next = Some(next.map_or(at, |n| n.min(at)));
        }
        let age = short_age(now.saturating_sub(then));
        if age != view.time {
            view.time = age;
            changed = true;
        }
    }
    (changed, next)
}

/// How long `v` is as JSON, counted without writing it out.
fn json_len<T: Serialize>(v: &T) -> usize {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut n = Count(0);
    let _ = serde_json::to_writer(&mut n, v);
    n.0
}

fn clip(s: &str, bytes: usize) -> String {
    if s.len() <= bytes { s.to_owned() } else { format!("{}…", &s[..s.floor_char_boundary(bytes)]) }
}

impl Frame {
    fn click(&self, action: Action) -> Click {
        Click { epoch: self.epoch, action }
    }

    fn ui(&self, action: Action) -> Ui {
        Ui::Click(self.click(action))
    }

    fn view(&self, block: &Helper) -> View<Ui> {
        let head = ui::row()
            .key("head")
            .role("collab.inbox.block.head")
            .child(ui::text(ui::span("My messages").style(ui::Token::Strong)))
            .child(ui::button("Close").on_click(self.ui(Action::Hide)));
        let mut main: Vec<Node<Ui>> = vec![head.into()];
        match &self.body {
            Body::List { first, total, picked, rows } => {
                let epoch = self.epoch;
                let tabs = inbox::tabs(format!("tabs-{epoch}"), self.waiting, [self.waits, self.infos], |waiting| self.ui(Action::Tab(waiting)));
                let list = if let Some(picked) = picked {
                    ui::list()
                        .key(format!("posts-{epoch}"))
                        .selected(format!("main.inbox.posts-{epoch}.{picked}"))
                        .children(rows.iter().enumerate().map(|(i, r)| inbox::inbox_item::<Ui>(r.category, r.unread, &r.title, &r.who, &r.time).key(i + first)))
                        .on_select(move |id| {
                            Ui::Click(Click { epoch, action: id.rsplit('.').next().and_then(|n| n.parse().ok()).map_or(Action::Return, Action::Pick) })
                        })
                        .into()
                } else {
                    App::inbox_empty_node(self.waiting)
                };
                let mut nav = ui::row().key(format!("nav-{epoch}"));
                if *total > rows.len() {
                    nav = nav.child(ui::button("Previous").on_click(self.ui(Action::Page(-1)))).child(ui::button("Next").on_click(self.ui(Action::Page(1))));
                }
                main.extend([tabs, list, nav.into()]);
                if block.hint {
                    main.push(ui::text("Return to collab to type.").key("hint").into());
                }
            }
            Body::Thread(t) => {
                let (read, dock) = self.thread(t, block);
                main.extend(read);
                let main = ui::col().key("inbox").role("collab.inbox.block").children(main);
                return View::new().main([main]).dock([ui::col().key(DOCK_KEY).role("collab.inbox.block.dock").children(dock)]);
            }
        }
        View::new().main([ui::col().key("inbox").role("collab.inbox.block").children(main)])
    }

    /// A conversation as the popup shows it, its buttons and the block's
    /// own composer under it.
    fn thread(&self, t: &ThreadView, block: &Helper) -> (Vec<Node<Ui>>, Vec<Node<Ui>>) {
        let nav = ui::row()
            .key("thread-head")
            .role("collab.inbox.block.nav")
            .child(ui::button("← Back").key("back").size(ui::ButtonSize::Sm).on_click(self.ui(Action::Back)))
            .child(ui::button("Show in stream").key("goto").size(ui::ButtonSize::Sm).on_click(self.ui(Action::Goto)));
        let subject = ui::text(ui::span(t.subject.clone()).style(ui::Token::Strong)).key("subject").role("collab.inbox.block.subject");
        let mut posts: Vec<Node<Ui>> = Vec::with_capacity(t.posts.len() + 2);
        if t.earlier > 0 {
            posts.push(
                ui::button(format!("Show earlier ({})", t.earlier)).key("earlier").size(ui::ButtonSize::Sm).on_click(self.ui(Action::Older(true))).into(),
            );
        }
        posts.extend(t.posts.iter().map(|p| inbox::conversation_post(p.key, &p.who, p.mine, p.time.clone(), p.body.clone()).into()));
        if t.later > 0 {
            posts.push(ui::button(format!("Show later ({})", t.later)).key("later").size(ui::ButtonSize::Sm).on_click(self.ui(Action::Older(false))).into());
        }
        // its key is the conversation's: a frame keeps where the person reads
        let scroll = ui::scroll().key(format!("thread-{}", t.conv)).role("collab.inbox.block.thread").prop("stick", "end").prop("grow", true).children(posts);
        // a button's id names its frame: a click on one drawn before does
        // not reach the button now in its place
        let mut acts = ui::row().key(format!("actions-{}", self.epoch)).role("collab.inbox.block.actions");
        for (n, label) in t.buttons.iter().enumerate() {
            acts = acts.child(ui::button(label.clone()).key(n).size(ui::ButtonSize::Sm).on_click(self.ui(Action::Button(n))));
        }
        let read: Vec<Node<Ui>> = vec![nav.into(), subject.into(), scroll.into()];
        // the buttons and the composer stay at the block's bottom
        let mut parts: Vec<Node<Ui>> = vec![acts.into()];
        if t.buttons.iter().any(|l| l.ends_with(ELSEWHERE)) {
            parts.push(ui::text(ui::span(format!("A button with{ELSEWHERE} continues in collab.")).style(ui::Token::Muted)).key("away").into());
        }
        if let Some((_, who)) = &t.to {
            // a late send names the conversation it was written in
            let conv = t.conv.clone();
            let draft = block.drafts.get(&t.conv);
            let text = draft.map_or("", |d| d.text());
            let cursor: usize = draft.map_or(0, |d| text[..d.cursor()].chars().map(char::len_utf16).sum());
            parts.push(
                ui::editor()
                    .key(format!("{REPLY_KEY}-{}", t.conv))
                    .text(text.to_owned())
                    .cursor(cursor)
                    .placeholder(format!("Reply to @{who}"))
                    .variant(ui::InputVariant::Field)
                    .max_lines(8u32)
                    .sendable(true)
                    .readonly(block.sending.is_some())
                    .on_send(move |t| Ui::Send(conv.clone(), t.to_owned()))
                    .on_edit(|e| Ui::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                    .into(),
            );
        }
        if let Some((_, why)) = block.notice.as_ref().filter(|(conv, _)| *conv == t.conv) {
            parts.push(ui::text(ui::span(why.clone()).style(ui::Token::Error)).key("notice").into());
        }
        (read, parts)
    }

    fn key(&self, key: &Key) -> Option<Click> {
        let key = key_event(key)?;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Body::Thread(_) = self.body {
            return match key.code {
                KeyCode::Esc => Some(self.click(Action::Back)),
                KeyCode::Char('e') if ctrl => Some(self.click(Action::Done)),
                _ => None,
            };
        }
        let action = match key.code {
            KeyCode::Up => Action::Step(-1),
            KeyCode::Down => Action::Step(1),
            KeyCode::Tab => Action::Tab(!self.waiting),
            KeyCode::PageUp => Action::Page(-1),
            KeyCode::PageDown => Action::Page(1),
            KeyCode::Enter => Action::Open,
            KeyCode::Char('e') if ctrl => Action::Done,
            KeyCode::Esc | KeyCode::Char('p') if key.code == KeyCode::Esc || ctrl => Action::Return,
            _ => return None,
        };
        Some(self.click(action))
    }
}

/// The block's composer, one id per conversation: a send Tern delivers
/// late from one drawn before has no handler in another's view.
const REPLY_KEY: &str = "reply";
const DOCK_KEY: &str = "compose";

fn reply_id(conv: &str) -> String {
    format!("dock.{DOCK_KEY}.{REPLY_KEY}-{conv}")
}

/// What the block's view sends: a click goes to the main process; the
/// composer's edits and its send stay in the block until Enter.
#[derive(Clone)]
enum Ui {
    Click(Click),
    Edit(usize, usize, String, usize, usize),
    /// Enter in conversation `.0`'s composer.
    Send(String, String),
}

/// The block's own state: the frame shown and the person's drafts, one per
/// conversation. A draft lives only here, so closing the block loses it.
#[derive(Default)]
struct Helper {
    frame: Option<Frame>,
    hint: bool,
    drafts: HashMap<String, crate::tui::prompt::Prompt>,
    /// The frame and the post each draft was begun in: its reply answers
    /// them or is refused, never a post that came after.
    pins: HashMap<String, (u64, i64)>,
    /// The reply sent and not answered yet, and its conversation.
    sending: Option<(u64, String)>,
    seq: u64,
    /// Why a conversation's last reply was not sent.
    notice: Option<(String, String)>,
}

impl Helper {
    fn conv(&self) -> Option<&ThreadView> {
        match &self.frame.as_ref()?.body {
            Body::Thread(t) => Some(t),
            Body::List { .. } => None,
        }
    }

    /// A frame from the main process: a reply's answer settles its draft.
    /// True when a conversation opened, so its composer takes the keys.
    fn frame(&mut self, f: Frame) -> bool {
        if let Some(ack) = &f.ack
            && let Some((_, conv)) = self.sending.take_if(|(seq, _)| *seq == ack.seq)
        {
            match &ack.refused {
                None => {
                    self.drafts.remove(&conv);
                }
                // read again, the person sends to what this frame shows
                Some(why) => {
                    if let Body::Thread(ThreadView { conv: shown, to: Some((to, _)), .. }) = &f.body
                        && *shown == conv
                    {
                        self.pins.insert(conv.clone(), (f.epoch, *to));
                    }
                    self.notice = Some((conv, why.clone()));
                }
            }
        }
        let before = self.conv().map(|t| t.conv.clone());
        self.frame = Some(f);
        let now = self.conv().map(|t| t.conv.clone());
        now.is_some() && before != now && self.conv().is_some_and(|t| t.to.is_some())
    }

    /// The draft of the conversation in sight; writing in it from empty
    /// pins it to the frame and the post it answers.
    fn draft(&mut self) -> Option<&mut crate::tui::prompt::Prompt> {
        let f = self.frame.as_ref().filter(|_| self.sending.is_none())?;
        let Body::Thread(ThreadView { conv, to: Some((to, _)), .. }) = &f.body else { return None };
        let d = self.drafts.entry(conv.clone()).or_default();
        if d.is_empty() {
            self.pins.insert(conv.clone(), (f.epoch, *to));
        }
        Some(d)
    }

    /// Enter in conversation `conv`'s composer: the reply goes once, to
    /// the post its draft was begun for. One too long, one from a view no
    /// longer in sight, or a second Enter before the answer sends nothing;
    /// the text stays.
    fn send(&mut self, conv: &str, text: &str) -> Option<Click> {
        if self.sending.is_some() || text.trim().is_empty() {
            return None;
        }
        self.drafts.entry(conv.to_owned()).or_default().set(text.to_owned());
        let shown = self.frame.as_ref().and_then(|f| match &f.body {
            Body::Thread(ThreadView { conv: c, to: Some((to, _)), .. }) if c == conv => Some((f.epoch, *to)),
            _ => None,
        });
        let Some(shown) = shown else {
            self.notice = Some((conv.to_owned(), CHANGED.into()));
            return None;
        };
        if text.len() > REPLY_BYTES {
            self.notice = Some((conv.to_owned(), TOO_LONG.into()));
            return None;
        }
        let (epoch, to) = self.pins.remove(conv).unwrap_or(shown);
        self.seq += 1;
        self.notice = None;
        self.sending = Some((self.seq, conv.to_owned()));
        Some(Click { epoch, action: Action::Send { seq: self.seq, to, text: text.to_owned() } })
    }

    /// A key Tern did not take in the composer: paste, a new line, Enter
    /// and Esc. True when the view changed.
    /// A key in a conversation. Tern sends the composer's keys too, as it
    /// does the main block's: they edit the draft here, and only Enter's
    /// reply leaves the block. True when the view changed.
    fn compose(&mut self, key: &Key) -> (bool, Option<Click>) {
        if key.name == "paste" {
            let text = key.text.clone().unwrap_or_default();
            return (self.draft().map(|d| d.insert_str(&text)).is_some(), None);
        }
        let Some(k) = key_event(key) else { return (false, None) };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let empty = self.conv().is_none_or(|t| self.drafts.get(&t.conv).is_none_or(|d| d.is_empty()));
        let edit: Option<fn(&mut crate::tui::prompt::Prompt)> = match k.code {
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => Some(|d| d.insert('\n')),
            KeyCode::Char('j') if ctrl => Some(|d| d.insert('\n')),
            KeyCode::Char('u') if ctrl => Some(|d| d.delete_to_home()),
            KeyCode::Char('w') if ctrl => Some(|d| d.delete_word()),
            KeyCode::Backspace if alt => Some(|d| d.delete_word()),
            KeyCode::Backspace => Some(|d| d.backspace()),
            KeyCode::Delete => Some(|d| d.delete()),
            KeyCode::Left => Some(|d| d.left()),
            KeyCode::Right => Some(|d| d.right()),
            KeyCode::Home => Some(|d| d.home()),
            KeyCode::End => Some(|d| d.end()),
            KeyCode::Up => Some(|d| _ = d.up()),
            KeyCode::Down => Some(|d| _ = d.down()),
            _ => None,
        };
        if let Some(edit) = edit {
            return (self.draft().map(edit).is_some(), None);
        }
        match k.code {
            KeyCode::Char(c) if !ctrl && !alt => (self.draft().map(|d| d.insert(c)).is_some(), None),
            KeyCode::Enter if !empty => {
                let conv = self.conv().map(|t| t.conv.clone()).unwrap_or_default();
                let text = self.drafts.get(&conv).map(|d| d.text().to_owned()).unwrap_or_default();
                let click = self.send(&conv, &text);
                (true, click)
            }
            // Esc leaves a conversation only with nothing written
            KeyCode::Esc if !empty => (false, None),
            _ => (false, self.frame.as_ref().and_then(|f| f.key(key))),
        }
    }

    fn edit(&mut self, from: usize, to: usize, text: &str, cursor: usize, len: usize) -> bool {
        let Some(d) = self.draft() else { return false };
        if len != d.text().encode_utf16().count() {
            return false;
        }
        d.edit(from, to, text, cursor);
        true
    }
}

/// The UI sends on a bounded queue; a slow exit or a stalled reader never
/// waits with the composer locked. Both ends use the same bounded frames.
struct Link<Send, Recv> {
    send: SyncSender<Send>,
    recv: Receiver<Recv>,
    #[cfg(unix)]
    socket: Stream,
}

impl<S: Serialize + Send + 'static, R: DeserializeOwned + Send + 'static> Link<S, R> {
    fn start(socket: Stream, wake: Option<tern_sdk::Waker>) -> io::Result<Self> {
        let (send, outgoing) = mpsc::sync_channel(1);
        let (incoming, recv) = mpsc::sync_channel(INCOMING);
        let mut writer = ipc::clone(&socket)?;
        let mut reader = BufReader::new(ipc::clone(&socket)?);
        let written = wake.clone();
        thread::spawn(move || {
            let mut line = Vec::new();
            for msg in outgoing {
                line.clear();
                if serde_json::to_writer(&mut line, &msg).is_err() || line.len() >= MAX_FRAME {
                    break;
                }
                line.push(b'\n');
                if writer.write_all(&line).is_err() {
                    break;
                }
                if let Some(w) = &written {
                    w.wake();
                }
            }
            #[cfg(unix)]
            let _ = ipc::shutdown_write(&writer);
        });
        thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                if std::io::Read::take(&mut reader, MAX_FRAME as u64).read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
                    break;
                }
                let Ok(msg) = serde_json::from_slice(&line) else { break };
                if incoming.try_send(msg).is_err() {
                    break;
                }
                if let Some(w) = &wake {
                    w.wake();
                }
            }
            drop(incoming);
            if let Some(w) = &wake {
                w.wake();
            }
        });
        Ok(Self {
            send,
            recv,
            #[cfg(unix)]
            socket,
        })
    }
}

#[cfg(unix)]
impl<S, R> Drop for Link<S, R> {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::Posted;

    fn post(app: &mut App, who: &str, kind: &str, body: &str) -> usize {
        let id = app.hub.post(who, kind, body).unwrap();
        app.posted(Posted { id, author: who.into(), kind: kind.into(), body: body.into(), mentions: vec!["robin".into()], about: Default::default() });
        app.entries.iter().position(|e| e.post == id).unwrap()
    }

    /// Opens the picked row in the block, as Enter does, and applies what
    /// the click routes.
    fn open(app: &mut App, routes: &mut Routes) {
        routes.update(app);
        let m = routes.route(app, Click { epoch: routes.epoch, action: Action::Open }).unwrap();
        app.on_msg(m);
        routes.update(app);
    }

    fn thread(routes: &Routes) -> &ThreadView {
        match &routes.frame.as_ref().unwrap().body {
            Body::Thread(t) => t,
            Body::List { .. } => panic!("the block shows its list"),
        }
    }

    #[test]
    fn a_pane_click_can_only_use_a_current_frame_and_its_offered_actions() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let alice = post(&mut app, "alice", "question", "@robin Is the parser ready?");
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let older = routes.epoch;
        // Reply is the block's composer, not a button
        assert_eq!(thread(&routes).buttons, ["Done"]);
        assert!(matches!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }), Some(Msg::InboxDone(i)) if i == alice));
        assert!(routes.route(&app, Click { epoch: older, action: Action::Button(40) }).is_none());
        // another row's post leaves the view, and its buttons, as they were
        post(&mut app, "bob", "question", "@robin Is the lexer ready?");
        assert!(matches!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }), Some(Msg::InboxDone(i)) if i == alice));
        let n = app.entries[alice].post;
        post(&mut app, "alice", "question", &format!("@robin re://{n} And the lexer?"));
        assert!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }).is_none());
        let epoch = routes.epoch;
        assert!(matches!(routes.route(&app, Click { epoch, action: Action::Button(0) }), Some(Msg::InboxDone(_))));
        assert!(thread(&routes).posts[0].body.contains("Is the parser ready?"));
        routes.pending = false;
        routes.update(&app);
        assert!(!routes.pending);
        assert!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }).is_none());
        assert!(routes.pending, "the current frame is sent back after a stale click");
    }

    #[test]
    fn the_pane_shares_inbox_labels_and_explanations_without_changing_tab_ids() {
        let mut app = App::offline(&["alice"]);
        app.tern = true;
        app.mailbox.tab = Some(true);
        let mut routes = Routes::default();
        routes.update(&app);
        let frame = routes.frame.as_ref().unwrap();
        let shown = frame.view(&Helper::default()).regions()[0].unwrap().to_json().to_string();
        assert!(shown.contains("Needs you 0") && shown.contains("Updates 0"), "{shown}");
        for waiting in [true, false] {
            assert!(shown.contains(inbox::inbox_empty_text(waiting).1));
        }
        assert!(shown.contains(r#""key":"waiting""#) && shown.contains(r#""key":"info""#), "{shown}");
    }

    #[test]
    fn pane_ages_refresh_at_label_boundaries_without_invalidating_clicks() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        let row = post(&mut app, "alice", "question", "@robin Is the parser ready?");
        let at = chrono::Utc::now().timestamp();
        app.entries[row].timestamp = Some(at);
        app.inbox_pick(row);
        let mut routes = Routes::default();
        routes.update_at(&app, at);
        let age = |routes: &Routes| match &routes.frame.as_ref().unwrap().body {
            Body::List { rows, .. } => rows[0].time.clone(),
            Body::Thread(_) => panic!("the list shows"),
        };
        assert_eq!(age(&routes), "now");
        let click = routes.frame.as_ref().unwrap().click(Action::Pick(0));

        routes.pending = false;
        routes.update_at(&app, at + 59);
        assert!(!routes.pending);
        routes.update_at(&app, at + 60);
        assert!(routes.pending);
        assert_eq!(age(&routes), "1m");
        assert_eq!(routes.frame.as_ref().unwrap().epoch, click.epoch);

        routes.pending = false;
        routes.update_at(&app, at + 119);
        assert!(!routes.pending);
        // the click from before the ages turned still opens its row
        assert!(matches!(routes.route(&app, click), Some(Msg::InboxPick(i)) if i == row));
    }

    #[test]
    fn a_late_tsp_approve_does_not_route_to_the_next_plan() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let first = super::super::inbox_tests::waiting_plan(&mut app);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let old = routes.frame.take().unwrap();
        let second = super::super::inbox_tests::waiting_plan(&mut app);
        app.inbox_pick(second);
        open(&mut app, &mut routes);
        let fresh = routes.frame.as_ref().unwrap();
        assert!(matches!(routes.buttons[0], Msg::PlanApprove(i) if i == second));
        let click = |f: &Frame| {
            let id = format!("dock.{DOCK_KEY}.actions-{}.0", f.epoch);
            format!("\x1b_tsp;e;{{\"ev\":\"action\",\"sf\":\"s1\",\"id\":\"{id}\",\"act\":\"click\"}}\x1b\\").into_bytes()
        };
        // Render both views before the terminal delivers the first click.
        // The generation must be in native IDs, not just Rust closures.
        let fake = super::super::tests::Fake(Default::default(), vec![click(&old)]);
        let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        let block = Helper::default();
        s.render(sf, old.view(&block)).unwrap();
        s.render(sf, fresh.view(&block)).unwrap();
        assert!(!matches!(s.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(..))));
        assert!(app.plan_waiting(first) && app.plan_waiting(second));

        let fake = super::super::tests::Fake(Default::default(), vec![click(fresh)]);
        let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.render(sf, fresh.view(&block)).unwrap();
        let Some(Input::Msg(Ui::Click(click), _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("the new plan's button must route") };
        assert!(matches!(routes.route(&app, click), Some(Msg::PlanApprove(i)) if i == second));
    }

    #[test]
    fn the_pane_snapshot_is_bounded_and_selection_keeps_the_same_row() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        let questions: Vec<_> = (0..(WINDOW * 3)).map(|n| post(&mut app, "alice", "question", &format!("@robin Check {n}?"))).collect();
        app.inbox_pick(questions[9]);
        let picked = app.mailbox.pick;
        let mut routes = Routes::default();
        routes.update(&app);
        let Body::List { total, rows, picked: at, first } = &routes.frame.as_ref().unwrap().body else { panic!("the list shows first") };
        assert_eq!(*total, questions.len());
        assert_eq!(rows.len(), WINDOW);
        let (first, at) = (*first, at.unwrap());
        assert!(rows[at - first].title.contains("Check 9?"));
        post(&mut app, "alice", "question", "@robin A newer question?");
        routes.update(&app);
        assert_eq!(app.mailbox.pick, picked);
        // a click opens the row, and the list it goes back to is where it was
        open(&mut app, &mut routes);
        assert!(thread(&routes).posts[0].body.contains("Check 9?"));
        let m = routes.route(&app, Click { epoch: 0, action: Action::Back });
        assert!(m.is_none());
        routes.update(&app);
        let Body::List { first: again, picked: still, .. } = &routes.frame.as_ref().unwrap().body else { panic!("Back shows the list") };
        assert_eq!(app.mailbox.pick, picked);
        assert_eq!((*again, *still), (first, Some(at + 1)));
    }

    #[test]
    fn a_click_on_any_row_in_sight_does_not_scroll_the_list() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        let questions: Vec<_> = (0..(WINDOW * 3)).map(|n| post(&mut app, "alice", "question", &format!("@robin Check {n}?"))).collect();
        app.inbox_pick(questions[WINDOW + 4]);
        let mut routes = Routes::default();
        routes.update(&app);
        let list = |routes: &Routes| match &routes.frame.as_ref().unwrap().body {
            Body::List { first, picked, .. } => (*first, *picked),
            Body::Thread(_) => panic!("the list shows"),
        };
        let (first, _) = list(&routes);
        assert!(first > 0 && first + WINDOW < questions.len(), "a window in the middle");
        for i in first..first + WINDOW {
            let m = routes.route(&app, routes.frame.as_ref().unwrap().click(Action::Pick(i))).unwrap();
            assert!(matches!(m, Msg::InboxPick(_)));
            app.on_msg(m);
            routes.update(&app);
            assert!(matches!(routes.frame.as_ref().unwrap().body, Body::Thread(_)), "row {i} opens");
            routes.route(&app, Click { epoch: 0, action: Action::Back });
            routes.update(&app);
            assert_eq!(list(&routes), (first, Some(i)), "row {i}");
        }
    }

    #[test]
    fn a_row_opens_its_whole_conversation_and_a_post_elsewhere_sends_nothing() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let asked = post(&mut app, "alice", "question", "@robin Which parser?\n\n```rust\nfn parse() {}\n```");
        let n = app.entries[asked].post;
        post(&mut app, "bob", "answer", &format!("@robin re://{n} The new one."));
        app.inbox_pick(asked);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let t = thread(&routes);
        assert_eq!(t.posts.len(), 2);
        assert!(t.posts[0].body.contains("```rust"));
        assert_eq!(t.to.as_ref().map(|(to, _)| *to), Some(n), "a reply answers the waiting question");
        // opened is read, and it still waits
        assert!(app.thread(asked).iter().all(|i| !app.unread.contains(i)));
        assert!(app.inbox().iter().any(|r| r.i >= asked && r.waiting));
        routes.pending = false;
        let epoch = routes.epoch;
        post(&mut app, "bob", "finding", "@robin The lexer is slow.");
        routes.update(&app);
        assert!(!routes.pending, "a post to another row changes nothing in sight");
        assert_eq!(routes.epoch, epoch);
        post(&mut app, "alice", "answer", &format!("@robin re://{n} Or the old one."));
        routes.update(&app);
        assert!(routes.pending);
        assert_eq!(thread(&routes).posts.len(), 3);
        // the list it goes back to counts bob's finding
        routes.route(&app, Click { epoch: 0, action: Action::Back });
        routes.update(&app);
        let f = routes.frame.as_ref().unwrap();
        assert_eq!((f.waits, f.infos), (app.inbox().waiting(), app.inbox().len() - app.inbox().waiting()));
        assert!(matches!(f.body, Body::List { .. }));
    }

    #[test]
    fn a_long_conversation_pages_within_a_frame_and_cuts_a_long_post() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        let root = post(&mut app, "alice", "question", &format!("@robin {}", "x".repeat(40 * 1024)));
        let n = app.entries[root].post;
        for k in 0..50 {
            post(&mut app, "alice", "answer", &format!("@robin re://{n} {k} {}", "y".repeat(8 * 1024)));
        }
        app.inbox_pick(root);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let size = |routes: &Routes| serde_json::to_vec(routes.frame.as_ref().unwrap()).unwrap().len();
        let t = thread(&routes);
        assert!(size(&routes) < MAX_FRAME);
        assert!(t.earlier > 0 && t.later == 0);
        assert_eq!(t.earlier + t.posts.len(), 51);
        assert!(t.posts.last().unwrap().body.contains("49 "));
        // Show earlier reaches the first post, cut, and Show later comes back
        let mut pages = 0;
        while thread(&routes).earlier > 0 {
            routes.route(&app, Click { epoch: 0, action: Action::Older(true) });
            routes.update(&app);
            assert!(size(&routes) < MAX_FRAME);
            pages += 1;
            assert!(pages < 10);
        }
        let first = &thread(&routes).posts[0];
        assert!(first.body.ends_with(CUT) && first.body.len() < POST_BYTES + CUT.len() + 8);
        while thread(&routes).later > 0 {
            routes.route(&app, Click { epoch: 0, action: Action::Older(false) });
            routes.update(&app);
        }
        assert!(thread(&routes).posts.last().unwrap().body.contains("49 "));
    }

    /// Each post of the conversation in the pages paged through, in order.
    fn page_through(app: &App, routes: &mut Routes, back: bool) -> Vec<usize> {
        let mut seen = Vec::new();
        loop {
            let t = thread(routes);
            let keys = t.posts.iter().map(|p| p.key);
            if back {
                seen.splice(0..0, keys);
            } else {
                seen.extend(keys);
            }
            if (if back { t.earlier } else { t.later }) == 0 {
                return seen;
            }
            routes.route(app, Click { epoch: 0, action: Action::Older(back) });
            routes.update(app);
        }
    }

    #[test]
    fn pages_of_different_sizes_pass_over_no_post_either_way() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        let root = post(&mut app, "alice", "question", "@robin Read these");
        let n = app.entries[root].post;
        for k in 0..24 {
            let kib = if k < 12 { 8 } else { 30 };
            post(&mut app, "alice", "answer", &format!("@robin re://{n} {k} {}", "y".repeat(kib * 1024)));
        }
        app.inbox_pick(root);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let all = app.thread(root);
        assert_eq!(all.len(), 25);
        assert_eq!(page_through(&app, &mut routes, true), all, "Show earlier");
        assert_eq!(page_through(&app, &mut routes, false), all, "Show later");
    }

    #[test]
    fn a_stream_cut_moves_no_post_text_to_another_post() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        post(&mut app, "bob", "finding", "@robin Before");
        let asked = post(&mut app, "alice", "question", "@robin First?");
        let n = app.entries[asked].post;
        post(&mut app, "bob", "answer", &format!("@robin re://{n} Second."));
        app.inbox_pick(asked);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let shown = |routes: &Routes| thread(routes).posts.iter().map(|p| (p.who.clone(), p.body.clone())).collect::<Vec<_>>();
        let before = shown(&routes);
        assert_eq!(before.len(), 2);
        app.drop_oldest(1);
        app.inbox_changed();
        routes.update(&app);
        assert_eq!(shown(&routes), before);
        assert_eq!(thread(&routes).posts.iter().map(|p| p.key).collect::<Vec<_>>(), app.thread(asked - 1));
    }

    #[test]
    fn a_post_to_another_row_builds_no_post_and_a_reply_shows() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let asked = post(&mut app, "alice", "question", "@robin Ship it?");
        let n = app.entries[asked].post;
        app.inbox_pick(asked);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let built = |routes: &Routes| routes.posts.posts.iter().map(|(p, _)| p.body.as_ptr()).collect::<Vec<_>>();
        let before = built(&routes);
        let epoch = routes.epoch;
        post(&mut app, "bob", "finding", "@robin Unrelated");
        routes.update(&app);
        assert_eq!(built(&routes), before, "no post is built again");
        assert_eq!(routes.epoch, epoch);
        // the person's own reply comes in sight; the post before is kept
        post(&mut app, "robin", "say", &format!("@alice re #{n} (\"Ship it?\"): Yes, ship it"));
        routes.update(&app);
        let t = thread(&routes);
        assert_eq!(t.posts.len(), 2);
        assert!(t.posts[1].mine && t.posts[1].body.contains("Yes, ship it"));
        assert_eq!(built(&routes)[0], before[0]);
    }

    #[test]
    fn a_conversation_of_escaped_text_pages_by_its_json_size() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        // 30 KiB of `\` is 60 KiB as JSON: five fit the raw budget, not the wire
        let slashes = "\\".repeat(30 * 1024);
        let root = post(&mut app, "alice", "question", &format!("@robin {slashes}"));
        let n = app.entries[root].post;
        for _ in 0..5 {
            post(&mut app, "alice", "answer", &format!("@robin re://{n} {slashes}"));
        }
        app.inbox_pick(root);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let size = |routes: &Routes| serde_json::to_vec(routes.frame.as_ref().unwrap()).unwrap().len();
        assert!(size(&routes) < MAX_FRAME, "{}", size(&routes));
        assert!(thread(&routes).earlier > 0);
        while thread(&routes).earlier > 0 {
            routes.route(&app, Click { epoch: 0, action: Action::Older(true) });
            routes.update(&app);
            assert!(size(&routes) < MAX_FRAME);
        }
    }

    #[test]
    fn a_reply_from_the_block_answers_its_post_and_a_changed_one_is_refused() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        app.input.insert_str("A draft in collab");
        let asked = post(&mut app, "alice", "question", "@robin Ship it?");
        let n = app.entries[asked].post;
        app.inbox_pick(asked);
        let mut routes = Routes::default();
        open(&mut app, &mut routes);
        let epoch = routes.epoch;
        assert!(routes.send(&mut app, epoch, n + 99, "yes").is_some_and(|why| why == CHANGED));
        // the same post, from a frame before this one
        assert!(routes.send(&mut app, epoch - 1, n, "yes").is_some_and(|why| why == CHANGED));
        assert!(routes.send(&mut app, epoch, n, &"z".repeat(REPLY_BYTES + 1)).is_some_and(|why| why.contains("32 KB")));
        // the main composer's own reply target stays
        let theirs = post(&mut app, "bob", "question", "@robin Lexer next?");
        app.mailbox.to = Some(app.entries[theirs].post);
        assert_eq!(routes.send(&mut app, epoch, n, "Yes, ship it."), None);
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        // as the popup's reply quotes it
        assert_eq!(recent[0].body, format!("@alice re #{n} (\"Ship it?\"): Yes, ship it."));
        assert_eq!(app.input.text(), "A draft in collab");
        assert_eq!(app.mailbox.to, Some(app.entries[theirs].post));
        routes.ack(1, None);
        assert!(routes.pending && routes.frame.as_ref().unwrap().ack.as_ref().is_some_and(|a| a.seq == 1 && a.refused.is_none()));
        // a reply the store did not save is refused, with why
        routes.update(&app);
        let epoch = routes.epoch;
        app.hub.write(|s| s.exec("DROP TABLE messages")).unwrap();
        let why = routes.send(&mut app, epoch, n, "Ship it again.").unwrap();
        assert!(why.starts_with("The reply was not sent: ") && !why.contains("Ship it again"), "{why}");
    }

    fn thread_frame(conv: &str, to: Option<i64>, ack: Option<Ack>) -> Frame {
        thread_at(1, conv, to, ack)
    }

    fn thread_at(epoch: u64, conv: &str, to: Option<i64>, ack: Option<Ack>) -> Frame {
        let view = ThreadView {
            conv: conv.into(),
            subject: "Ship it?".into(),
            to: to.map(|n| (n, "alice".into())),
            earlier: 0,
            later: 0,
            posts: Vec::new(),
            buttons: Vec::new(),
        };
        Frame { epoch, waiting: true, waits: 1, infos: 0, body: Body::Thread(view), ack }
    }

    #[test]
    fn the_block_keeps_a_draft_per_conversation_until_its_reply_is_sent() {
        let mut block = Helper::default();
        assert!(block.frame(thread_frame("p1", Some(1), None)), "a conversation opened takes the keys");
        assert!(block.edit(0, 0, "Yes", 3, 0));
        assert!(!block.edit(0, 0, "stale", 5, 0), "an edit measured on other text is dropped");
        block.frame(thread_frame("p2", Some(2), None));
        assert!(block.draft().unwrap().is_empty());
        block.frame(thread_frame("p1", Some(1), None));
        assert_eq!(block.draft().unwrap().text(), "Yes");
        // too long: refused here, kept
        assert!(block.send("p1", &"z".repeat(REPLY_BYTES + 1)).is_none());
        assert!(block.notice.as_ref().is_some_and(|(c, n)| c == "p1" && n.contains("32 KB")));
        let Some(Click { epoch: 1, action: Action::Send { seq, to: 1, text } }) = block.send("p1", "Yes") else { panic!("the reply goes") };
        assert_eq!(text, "Yes");
        assert!(block.send("p1", "Yes").is_none(), "one reply in flight");
        assert!(block.draft().is_none(), "the composer waits for the answer");
        // refused: the text stays, with why
        block.frame(thread_frame("p1", Some(1), Some(Ack { seq, refused: Some(CHANGED.into()) })));
        assert_eq!(block.drafts["p1"].text(), "Yes");
        assert_eq!(block.notice, Some(("p1".into(), CHANGED.into())));
        // sent: the draft goes
        let Some(Click { action: Action::Send { seq, .. }, .. }) = block.send("p1", "Yes") else { panic!("sent again") };
        block.frame(thread_frame("p1", Some(1), Some(Ack { seq, refused: None })));
        assert!(!block.drafts.contains_key("p1"));
        // a row that takes no reply has no composer
        block.frame(thread_frame("f3", None, None));
        assert!(block.draft().is_none());
    }

    #[test]
    fn a_late_reply_keeps_the_post_and_view_it_was_written_for() {
        let mut block = Helper::default();
        block.frame(thread_at(1, "p1", Some(1), None));
        assert!(block.edit(0, 0, "Yes", 3, 0));
        // alice answered while the person wrote: the reply still names
        // post 1 in frame 1, which the main process refuses
        block.frame(thread_at(2, "p1", Some(5), None));
        let Some(Click { epoch: 1, action: Action::Send { seq, to: 1, .. } }) = block.send("p1", "Yes") else { panic!("pinned to post 1") };
        block.frame(thread_at(2, "p1", Some(5), Some(Ack { seq, refused: Some(CHANGED.into()) })));
        assert_eq!(block.drafts["p1"].text(), "Yes");
        // read again, it answers what is in sight
        let Some(Click { epoch: 2, action: Action::Send { seq, to: 5, .. } }) = block.send("p1", "Yes") else { panic!("sent to post 5") };
        block.frame(thread_at(2, "p1", Some(5), Some(Ack { seq, refused: None })));

        // Tern delivers p1's send after p2 is drawn: nothing goes, p1 keeps it
        block.frame(thread_at(3, "p2", Some(7), None));
        assert!(block.send("p1", "Later").is_none());
        assert_eq!(block.drafts["p1"].text(), "Later");
        assert!(!block.drafts.contains_key("p2"));
        let shown = |block: &Helper| block.frame.as_ref().unwrap().view(block).regions()[1].unwrap().to_json().to_string();
        assert!(!shown(&block).contains(CHANGED), "p2 does not show p1's notice");
        block.frame(thread_at(4, "p1", Some(5), None));
        assert!(shown(&block).contains(CHANGED));

        // the SDK sends a fixed id only to the view drawn last
        let send = |conv: &str| {
            let id = reply_id(conv);
            format!("\x1b_tsp;e;{{\"ev\":\"send\",\"sf\":\"s1\",\"id\":\"{id}\",\"text\":\"Later\"}}\x1b\\").into_bytes()
        };
        let (p1, p2) = (thread_at(4, "p1", Some(5), None), thread_at(5, "p2", Some(7), None));
        let fake = super::super::tests::Fake(Default::default(), vec![send("p1"), send("p2")]);
        let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.render(sf, p1.view(&block)).unwrap();
        s.render(sf, p2.view(&block)).unwrap();
        let mut got = Vec::new();
        for _ in 0..4 {
            if let Ok(Some(Input::Msg(Ui::Send(conv, _), _))) = s.next(Some(Duration::from_millis(20))) {
                got.push(conv);
            }
        }
        assert_eq!(got, ["p2"]);
    }

    #[test]
    fn the_restart_marker_is_one_use_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(REOPEN);
        let old = std::fs::File::create(&path).unwrap();
        old.set_modified(std::time::SystemTime::now() - Duration::from_secs(121)).unwrap();
        drop(old);
        assert!(!take_reopen(&path));
        assert!(!path.exists());
        std::fs::write(&path, "").unwrap();
        assert!(take_reopen(&path));
        assert!(!take_reopen(&path));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_one_side_interrupts_the_other_side_socket_reader() {
        let (main, helper) = Stream::pair().unwrap();
        let main = Link::<Frame, Click>::start(main, None).unwrap();
        let helper = Link::<Click, Frame>::start(helper, None).unwrap();
        helper.send.try_send(Click { epoch: 7, action: Action::Tab(true) }).unwrap();
        assert_eq!(main.recv.recv_timeout(Duration::from_secs(1)).unwrap().epoch, 7);
        drop(main);
        assert!(matches!(helper.recv.recv_timeout(Duration::from_secs(1)), Err(mpsc::RecvTimeoutError::Disconnected)));
    }

    #[cfg(unix)]
    #[test]
    fn send_back_from_the_pane_keeps_the_plan_note_focus() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        super::super::inbox_tests::waiting_plan(&mut app);
        let (mut pane, helper) = Pane::test_pair();
        pane.poll(&mut app, None);
        let frame = helper.recv.recv_timeout(Duration::from_secs(1)).unwrap();
        helper.send.try_send(frame.click(Action::Open)).unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        let frame = loop {
            pane.poll(&mut app, None);
            if let Ok(f) = helper.recv.try_recv()
                && matches!(f.body, Body::Thread(_))
            {
                break f;
            }
            assert!(Instant::now() < until, "the conversation did not open");
            thread::sleep(Duration::from_millis(1));
        };
        let Body::Thread(t) = &frame.body else { unreachable!() };
        let button = t.buttons.iter().position(|label| label == &format!("Send back{ELSEWHERE}")).unwrap();
        helper.send.try_send(frame.click(Action::Button(button))).unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        loop {
            let (changed, effect) = pane.poll(&mut app, None);
            if changed {
                assert_eq!(effect.caret, Some(PLAN_NOTE));
                break;
            }
            assert!(Instant::now() < until, "click did not reach the app");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(app.noting.is_some());
    }

    #[test]
    fn inbox_popup_opens_without_a_split_even_in_a_narrow_tern_surface() {
        let mut app = App::offline(&["alice"]);
        app.tern = true;
        app.surface.cols = 40;
        let count = app.entries.len();
        app.on_msg(Msg::Inbox);
        assert!(matches!(app.panel, Some((Panel::Inbox, 0))));
        app.tern_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(app.panel.is_none());
        app.tern_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(matches!(app.panel, Some((Panel::Inbox, 0))));
        assert_eq!(app.entries.len(), count);
    }

    #[test]
    fn open_beside_requires_local_tern_and_is_disabled_while_connecting() {
        let mut app = App::offline(&["alice"]);
        app.tern = true;
        app.panel = Some((Panel::Inbox, 0));
        let layer = |app: &App| app.view().regions()[2].unwrap().to_json();
        fn button(node: &serde_json::Value) -> Option<&serde_json::Value> {
            if node["p"]["key"] == "beside" {
                return Some(&node["p"]);
            }
            node["c"].as_array()?.iter().find_map(button)
        }
        assert!(button(&layer(&app)).is_none());
        for busy in [false, true] {
            app.surface.inbox_pane = Some(busy);
            let view = layer(&app);
            let props = button(&view).unwrap();
            assert_eq!(props["icon"], "split");
            assert_eq!(props["title"], "Open beside collab");
            assert_eq!(props["aria"], "Open beside collab");
            assert_eq!(props["disabled"], busy);
        }
    }

    #[test]
    fn duplicate_and_failed_opens_preserve_the_popup_and_clean_up() {
        let mut app = App::offline(&["alice"]);
        let mut pane = Pane::default();
        app.panel = Some((Panel::Inbox, 7));
        let count = app.entries.len();
        let (_, server) = crate::runtime::server::start(&app.paths).unwrap();
        let invite = server.invite_inbox_within(Duration::ZERO).unwrap();
        let invitation = invite.path().to_owned();
        let stop = Arc::new(AtomicU64::new(0));
        let ownership = Arc::downgrade(&stop);
        let (result, receiver) = mpsc::sync_channel(1);
        assert!(result.try_send(Ok(Block { launch: None, id: 21, stop })).is_ok());
        pane.opening =
            Some(Opening { invite, result: receiver, cancel: Arc::new(AtomicBool::new(false)), stop: CommandCut::start(&app.surface.inbox_stop), split: None });
        pane.launch(&mut app, None, None);
        assert_eq!(pane.opening.as_ref().unwrap().invite.path(), invitation);
        assert_eq!(app.entries.len(), count);
        assert!(pane.poll(&mut app, None).0);
        assert!(ownership.upgrade().is_none());
        assert!(!invitation.exists());
        assert!(matches!(app.panel, Some((Panel::Inbox, 7))));
        assert_eq!(app.entries.len(), count + 1);
        assert!(!pane.poll(&mut app, None).0);
        let reason = pane.reason.clone().unwrap();
        pane.fallback(&mut app, &reason);
        assert_eq!(app.entries.len(), count + 1);
        server.close().unwrap();
    }

    #[test]
    fn stop_cancels_old_commands_and_cleanup_checks_the_exact_foreground() {
        let mut app = App::offline(&[]);
        let old = CommandCut::start(&app.surface.inbox_stop);
        app.stop_named(&["all".into()]);
        assert!(old.cancelled());
        assert!(!CommandCut::start(&app.surface.inbox_stop).cancelled());
        let launch = Launch { parent: 1, executable: "collab".into(), permit: "permit".into() };
        assert!(launch.owns(br#"{"foreground":{"argv":["collab","inbox-pane","permit"]}}"#));
        assert!(!launch.owns(br#"{"foreground":{"argv":["collab","inbox-pane","other"]}}"#));
        assert!(!launch.owns(br#"{"foreground":{"argv":["bash"]}}"#));
    }

    #[cfg(unix)]
    #[test]
    fn an_unread_socket_does_not_stall_enqueue_or_close() {
        let (main, _unread) = Stream::pair().unwrap();
        let done = thread::spawn(move || {
            let client = Link::<String, Click>::start(main, None).unwrap();
            let big = "x".repeat(MAX_FRAME - 16);
            client.send.send(big.clone()).unwrap();
            client.send.send(big.clone()).unwrap();
            assert!(matches!(client.send.try_send(big), Err(TrySendError::Full(_))));
            drop(client);
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        while !done.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(done.is_finished());
        done.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn opening_an_inbox_block_does_not_take_the_composer_draft() {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.tern = true;
        app.input.insert_str("An unfinished draft");
        let (mut pane, _helper) = Pane::test_connection();
        let before = app.input.cursor();
        pane.poll(&mut app, None);
        post(&mut app, "alice", "question", "@robin Please check the latest draft.");
        pane.poll(&mut app, None);
        assert!(pane.active());
        assert_eq!(app.input.text(), "An unfinished draft");
        assert_eq!(app.input.cursor(), before);
        assert!(app.panel.is_none());
    }
}
