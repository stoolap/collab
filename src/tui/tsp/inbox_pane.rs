//! The Tern Inbox block. Only the main App owns rows, selection and actions.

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
    let mut s: Session<Click> =
        Session::connect(super::options()).map_err(io::Error::other)?.ok_or_else(|| io::Error::other("Tern's surface is unavailable."))?;
    let socket = wire::connect(path, stop)?;
    let link = Link::<Click, Frame>::start(socket, s.waker())?;
    let sf = s.open(SurfaceOptions::inline().title("My messages").role("collab.inbox.block")).map_err(io::Error::other)?;
    s.stylesheet(sf, "collab-inbox", Some(inbox::SHEET)).map_err(io::Error::other)?;
    let mut frame = None;
    let mut hint = false;
    while !stop.load(Ordering::Acquire) {
        let mut next = None;
        loop {
            match link.recv.try_recv() {
                Ok(f) => next = Some(f),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if let Some(f) = next {
            s.render(sf, f.view(hint)).map_err(io::Error::other)?;
            frame = Some(f);
        }
        let timeout = if s.waker().is_some() { Duration::from_millis(200) } else { Duration::from_millis(30) };
        let click = match s.next(Some(timeout)) {
            Ok(Some(Input::Msg(click, _))) => Some(click),
            Ok(Some(Input::Key(key))) => {
                let action = frame.as_ref().and_then(|f| f.key(&key));
                let next_hint = action.is_none();
                if let Some(f) = &frame
                    && hint != next_hint
                {
                    hint = next_hint;
                    s.render(sf, f.view(hint)).map_err(io::Error::other)?;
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
                    _ => {
                        if let Some(m) = open.routes.route(app, click) {
                            let fx = app.on_msg(m);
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

#[derive(Clone, Serialize, Deserialize)]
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
    first: usize,
    total: usize,
    picked: Option<usize>,
    rows: Vec<RowView>,
    preview: String,
    buttons: Vec<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Click {
    epoch: u64,
    action: Action,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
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
}

/// Have no route from the wire to an arbitrary `Msg`. Button numbers are
/// meaningful only in the frame in which the main App offered them.
#[derive(Default)]
struct Routes {
    key: Option<(Rc<inbox::Rows>, Option<bool>, Option<inbox::RowId>)>,
    epoch: u64,
    buttons: Option<inbox::OpenRow>,
    frame: Option<Frame>,
    pending: bool,
    next_age: Option<i64>,
}

impl Routes {
    fn update(&mut self, app: &App) {
        self.update_at(app, chrono::Utc::now().timestamp());
    }

    fn update_at(&mut self, app: &App, now: i64) {
        let rows = app.inbox();
        if self.key.as_ref().is_some_and(|(old, w, p)| Rc::ptr_eq(old, &rows) && *w == app.mailbox.tab && *p == app.mailbox.pick) {
            if self.next_age.is_some_and(|at| now >= at) {
                let (tab, _) = app.side_tab();
                self.refresh_ages(app, &tab, now);
            }
            return;
        }
        let (tab, picked) = app.side_tab();
        let waiting = app.inbox_waiting_tab();
        self.epoch = self.epoch.wrapping_add(1);
        let first = picked.unwrap_or_default().saturating_sub(WINDOW / 2).min(tab.len().saturating_sub(WINDOW));
        let open = picked.map(|i| app.open_row(&tab[i]));
        self.frame = Some(Frame {
            epoch: self.epoch,
            waiting,
            waits: rows.waiting(),
            infos: rows.len() - rows.waiting(),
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
            preview: open.as_ref().map(|(text, _)| text.lines().take(12).map(|line| clip(line, 1024)).collect::<Vec<_>>().join("\n")).unwrap_or_default(),
            buttons: open.as_ref().map(|(_, buttons)| buttons.iter().map(|(label, _)| (*label).into()).collect()).unwrap_or_default(),
        });
        self.pending = true;
        self.key = Some((rows, app.mailbox.tab, app.mailbox.pick));
        self.buttons = open;
        self.refresh_ages(app, &tab, now);
    }

    // The visible window is bounded. A label change does not change the actions
    // or their epoch, so a click from before this refresh is still valid.
    fn refresh_ages(&mut self, app: &App, tab: &[inbox::Row], now: i64) {
        let Some(frame) = &mut self.frame else { return };
        self.next_age = None;
        for (view, row) in frame.rows.iter_mut().zip(tab.iter().skip(frame.first)) {
            let Some(then) = app.entries[row.i].timestamp else { continue };
            if let Some(at) = super::text::next_short_age(then, now) {
                self.next_age = Some(self.next_age.map_or(at, |next| next.min(at)));
            }
            let age = short_age(now.saturating_sub(then));
            if age != view.time {
                view.time = age;
                self.pending = true;
            }
        }
    }

    fn route(&mut self, app: &App, click: Click) -> Option<Msg> {
        self.update(app);
        if click.epoch != self.epoch {
            self.pending = true;
            return None;
        }
        let (tab, selected) = app.side_tab();
        let selected = selected.and_then(|i| tab.get(i));
        let action = match click.action {
            Action::Pick(i) => {
                let f = self.frame.as_ref()?;
                (f.first..f.first + f.rows.len()).contains(&i).then(|| Msg::InboxPick(tab[i].i))
            }
            Action::Tab(waiting) => Some(Msg::InboxTab(waiting)),
            Action::Open => selected.map(|r| Msg::InboxAct(r.i)),
            Action::Done => selected.filter(|r| r.waiting).map(|r| Msg::InboxDone(r.i)),
            Action::Button(i) => self.buttons.as_ref().and_then(|(_, buttons)| buttons.get(i)).map(|(_, m)| m.clone()),
            Action::Step(n) | Action::Page(n) => {
                let (_, at) = app.side_tab();
                let at = at?.saturating_add_signed(n.signum() as isize * if matches!(click.action, Action::Page(_)) { WINDOW as isize } else { 1 });
                tab.get(at.min(tab.len().saturating_sub(1))).map(|r| Msg::InboxPick(r.i))
            }
            Action::Hide | Action::Return => None,
        };
        self.pending |= action.is_none();
        action
    }
}

fn clip(s: &str, bytes: usize) -> String {
    if s.len() <= bytes { s.to_owned() } else { format!("{}…", &s[..s.floor_char_boundary(bytes)]) }
}

impl Frame {
    fn click(&self, action: Action) -> Click {
        Click { epoch: self.epoch, action }
    }

    fn view(&self, hint: bool) -> View<Click> {
        let epoch = self.epoch;
        let tabs = inbox::tabs(format!("tabs-{epoch}"), self.waiting, [self.waits, self.infos], |waiting| self.click(Action::Tab(waiting)));
        let list = if let Some(picked) = self.picked {
            ui::list()
                .key(format!("posts-{epoch}"))
                .selected(format!("main.inbox.posts-{epoch}.{picked}"))
                .children(
                    self.rows.iter().enumerate().map(|(i, r)| inbox::inbox_item::<Click>(r.category, r.unread, &r.title, &r.who, &r.time).key(i + self.first)),
                )
                .on_select(move |id| Click { epoch, action: id.rsplit('.').next().and_then(|n| n.parse().ok()).map_or(Action::Return, Action::Pick) })
                .into()
        } else {
            App::inbox_empty_node(self.waiting)
        };
        let mut nav = ui::row().key(format!("nav-{epoch}"));
        if self.total > self.rows.len() {
            nav = nav.child(ui::button("Previous").on_click(self.click(Action::Page(-1)))).child(ui::button("Next").on_click(self.click(Action::Page(1))));
        }
        let mut proof = ui::row().key(format!("actions-{epoch}")).role("collab.inbox.block.actions");
        for (n, label) in self.buttons.iter().enumerate() {
            proof = proof.child(ui::button(label.clone()).key(n).on_click(self.click(Action::Button(n))));
        }
        let mut main: Vec<Node<Click>> = vec![
            ui::row()
                .key("head")
                .role("collab.inbox.block.head")
                .child(ui::text(ui::span("My messages").style(ui::Token::Strong)))
                .child(ui::button("Close").on_click(self.click(Action::Hide)))
                .into(),
            tabs,
            list,
            nav.into(),
            ui::md(self.preview.clone()).key("preview").role("collab.inbox.block.preview").into(),
            proof.into(),
        ];
        if hint {
            main.push(ui::text("Return to collab to type.").key("hint").into());
        }
        View::new().main([ui::col().key("inbox").role("collab.inbox.block").children(main)])
    }

    fn key(&self, key: &Key) -> Option<Click> {
        let key = key_event(key)?;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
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

    #[test]
    fn a_pane_click_can_only_use_a_current_frame_and_its_offered_actions() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let alice = post(&mut app, "alice", "question", "@robin Is the parser ready?");
        let mut routes = Routes::default();
        routes.update(&app);
        let older = routes.epoch;
        assert!(matches!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }), Some(Msg::InboxAct(i)) if i == alice));
        assert!(routes.route(&app, Click { epoch: older, action: Action::Button(40) }).is_none());
        post(&mut app, "bob", "question", "@robin Is the lexer ready?");
        assert!(routes.route(&app, Click { epoch: older, action: Action::Button(0) }).is_none());
        app.inbox_pick(alice);
        routes.update(&app);
        let epoch = routes.epoch;
        assert!(matches!(routes.route(&app, Click { epoch, action: Action::Button(0) }), Some(Msg::InboxAct(i)) if i == alice));
        assert!(routes.frame.as_ref().unwrap().preview.contains("Is the parser ready?"));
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
        let shown = frame.view(false).regions()[0].unwrap().to_json().to_string();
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
        let frame = routes.frame.as_ref().unwrap();
        assert_eq!(frame.rows[0].time, "now");
        let click = frame.click(Action::Button(0));

        routes.pending = false;
        routes.update_at(&app, at + 59);
        assert!(!routes.pending);
        routes.update_at(&app, at + 60);
        assert!(routes.pending);
        assert_eq!(routes.frame.as_ref().unwrap().rows[0].time, "1m");
        assert_eq!(routes.frame.as_ref().unwrap().epoch, click.epoch);
        assert!(matches!(routes.route(&app, click), Some(Msg::InboxAct(i)) if i == row));

        routes.pending = false;
        routes.update_at(&app, at + 119);
        assert!(!routes.pending);
    }

    #[test]
    fn a_late_tsp_approve_does_not_route_to_the_next_plan() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.tern = true;
        let first = super::super::inbox_tests::waiting_plan(&mut app);
        let mut routes = Routes::default();
        routes.update(&app);
        let old = routes.frame.take().unwrap();
        let second = super::super::inbox_tests::waiting_plan(&mut app);
        app.inbox_pick(second);
        routes.update(&app);
        let fresh = routes.frame.as_ref().unwrap();
        assert!(matches!(routes.buttons.as_ref().unwrap().1[0].1, Msg::PlanApprove(i) if i == second));
        let click = |f: &Frame| {
            let id = format!("main.inbox.actions-{}.0", f.epoch);
            format!("\x1b_tsp;e;{{\"ev\":\"action\",\"sf\":\"s1\",\"id\":\"{id}\",\"act\":\"click\"}}\x1b\\").into_bytes()
        };
        // Render both views before the terminal delivers the first click.
        // The generation must be in native IDs, not just Rust closures.
        let fake = super::super::tests::Fake(Default::default(), vec![click(&old)]);
        let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.render(sf, old.view(false)).unwrap();
        s.render(sf, fresh.view(false)).unwrap();
        assert!(!matches!(s.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(..))));
        assert!(app.plan_waiting(first) && app.plan_waiting(second));

        let fake = super::super::tests::Fake(Default::default(), vec![click(fresh)]);
        let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.render(sf, fresh.view(false)).unwrap();
        let Some(Input::Msg(click, _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("the new plan's button must route") };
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
        let frame = routes.frame.as_ref().unwrap();
        assert_eq!(frame.total, questions.len());
        assert_eq!(frame.rows.len(), WINDOW);
        assert!(frame.preview.contains("Check 9?"));
        post(&mut app, "alice", "question", "@robin A newer question?");
        routes.update(&app);
        assert_eq!(app.mailbox.pick, picked);
        assert!(routes.frame.unwrap().preview.contains("Check 9?"));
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
        let button = frame.buttons.iter().position(|label| label == "Send back").unwrap();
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
