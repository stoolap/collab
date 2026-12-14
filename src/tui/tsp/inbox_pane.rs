//! The Tern Inbox block. Only the main App owns rows, selection and actions.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{SyncSender, TryRecvError, TrySendError},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{inbox, *};
use crate::runtime::ipc::{self, Stream};
use crate::runtime::{inbox as wire, server::Server};

const WINDOW: usize = 16;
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
    let result = child_loop(path, interrupt.flag());
    // A successful exit can still leave an exited block in Tern's list.
    let _ = control(["close", &id.to_string()], &|| false);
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

fn parent_id() -> Option<u64> {
    std::env::var("TERN_PANE").ok()?.parse().ok().filter(|n| *n != 0)
}

fn control<'a>(args: impl IntoIterator<Item = &'a str>, cancelled: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    let mut cmd = Command::new("tern");
    cmd.args(args).stderr(Stdio::null());
    let until = Instant::now() + Duration::from_secs(2);
    let (bytes, done) = crate::harness::run_command_polling(&mut cmd, &|| cancelled() || Instant::now() >= until, Duration::from_millis(5)).ok()??;
    done.success().then_some(bytes)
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
        let Ok(proc) = serde_json::from_slice::<serde_json::Value>(&json) else { return };
        // Another program can now be in this pane. Only our exact command
        // with its unique permit identifies the process we started.
        let Some(argv) = proc.pointer("/foreground/argv").and_then(serde_json::Value::as_array) else { return };
        if argv.iter().map(serde_json::Value::as_str).eq([self.executable.to_str(), Some(COMMAND), self.permit.to_str()]) {
            let _ = control(["close", &id], cancelled);
        }
    }
}

struct Opening {
    invite: wire::Invitation,
    result: Receiver<Result<(Launch, u64), &'static str>>,
    cancel: Arc<AtomicBool>,
    split: Option<(Launch, u64)>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Open {
    launch: Launch,
    pane: u64,
    link: Link<Frame, Click>,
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
        let start = || {
            let parent = parent_id().ok_or("Tern did not identify this block")?;
            let executable = crate::platform::paths::exe().map_err(|_| "the collab executable is unavailable")?;
            let invite = server.ok_or("the group is closing")?.invite_inbox().map_err(|_| "could not create the local invitation")?;
            let launch = Launch { parent, executable, permit: invite.path().to_owned() };
            let (done, result) = mpsc::sync_channel(1);
            let cancel = Arc::new(AtomicBool::new(false));
            let stopped = cancel.clone();
            thread::spawn(move || {
                let res = launch.open(&|| stopped.load(Ordering::Acquire)).map(|id| (launch, id)).ok_or("Tern could not split this block");
                let _ = done.try_send(res);
                if let Some(w) = wake {
                    w.wake();
                }
            });
            Ok(Opening { invite, result, cancel, split: None })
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
        app.panel = Some((Panel::Inbox, 0));
    }

    pub(super) fn close(&mut self, app: &mut App, hide: bool) {
        self.opening = None;
        if let Some(open) = self.open.take() {
            let Open { link, launch, pane, .. } = open;
            // Closing the socket makes a live helper close its own pane.
            // Check the identity before tidying up an unresponsive helper.
            drop(link);
            thread::spawn(move || launch.close(pane, &|| false));
        }
        if hide {
            app.hide_side(true);
        }
    }

    pub(super) fn focus_main(&self) {
        if let Some(parent) = parent_id() {
            thread::spawn(move || {
                let _ = control(["focus", &parent.to_string()], &|| false);
            });
        }
    }

    /// Run on the Tern loop after the group's events. There is no socket
    /// read, command wait or transcript walk on an unchanged frame.
    pub(super) fn poll(&mut self, app: &mut App, wake: Option<tern_sdk::Waker>) -> (bool, bool) {
        let mut changed = false;
        let mut focus = false;
        if let Some(opening) = &mut self.opening {
            let connected = (|| {
                if opening.split.is_none() {
                    match opening.result.try_recv() {
                        Ok(res) => opening.split = Some(res?),
                        Err(TryRecvError::Empty) => return Ok(None),
                        Err(_) => return Err("Tern did not return a block".to_owned()),
                    }
                }
                let Some(socket) = opening.invite.try_accept().map_err(|err| err.to_string())? else { return Ok(None) };
                let Some((launch, pane)) = opening.split.take() else { return Err("Tern did not return a block".into()) };
                let link = Link::start(socket, wake).map_err(|_| "could not connect the local block".to_owned())?;
                Ok(Some(Open { launch, pane, link, routes: Routes::default() }))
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
        while let Some(open) = &mut self.open {
            match open.link.recv.try_recv() {
                Ok(click) => match click.action {
                    Action::Hide => {
                        self.close(app, true);
                        changed = true;
                        break;
                    }
                    Action::Return => focus = true,
                    _ => {
                        if let Some(m) = open.routes.route(app, click) {
                            let fx = app.on_msg(m);
                            focus |= fx.caret.is_some();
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
        (changed, focus)
    }

    pub(super) fn key(&mut self, app: &mut App, key: KeyEvent) -> bool {
        if !app.mailbox.keys {
            return false;
        }
        let Some(open) = &mut self.open else { return false };
        open.routes.update(app);
        let action = match key.code {
            KeyCode::Up => Action::Step(-1),
            KeyCode::Down => Action::Step(1),
            KeyCode::Enter => Action::Open,
            KeyCode::Tab => Action::Tab(!app.inbox_waiting_tab()),
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => Action::Done,
            _ => {
                app.mailbox.keys = false;
                return false;
            }
        };
        if let Some(m) = open.routes.route(app, Click { epoch: open.routes.epoch, action }) {
            app.on_msg(m);
        }
        true
    }

    #[cfg(all(test, unix))]
    pub(super) fn test_connection() -> (Self, impl Drop) {
        let (main, helper) = Stream::pair().unwrap();
        let helper = Link::<Click, Frame>::start(helper, None).unwrap();
        let open = Open {
            launch: Launch { parent: 1, executable: PathBuf::new(), permit: PathBuf::new() },
            pane: 2,
            link: Link::start(main, None).unwrap(),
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
}

impl Routes {
    fn update(&mut self, app: &App) {
        let rows = app.inbox();
        if self.key.as_ref().is_some_and(|(old, w, p)| Rc::ptr_eq(old, &rows) && *w == app.mailbox.tab && *p == app.mailbox.pick) {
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
                    who: clip(&r.who, 512),
                    time: app.surface.clock(&app.entries[r.i].at),
                })
                .collect(),
            preview: open.as_ref().map(|(text, _)| text.lines().take(12).map(|line| clip(line, 1024)).collect::<Vec<_>>().join("\n")).unwrap_or_default(),
            buttons: open.as_ref().map(|(_, buttons)| buttons.iter().map(|(label, _)| (*label).into()).collect()).unwrap_or_default(),
        });
        self.pending = true;
        self.key = Some((rows, app.mailbox.tab, app.mailbox.pick));
        self.buttons = open;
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
        let tabs = ui::tabs()
            .key("tabs")
            .active(if self.waiting { "waiting" } else { "info" })
            .tab("waiting", format!("Waiting {}", self.waits))
            .tab("info", format!("Info {}", self.infos))
            .on_select(move |id| Click { epoch, action: Action::Tab(id == "waiting") });
        let list = if let Some(picked) = self.picked {
            ui::list()
                .key("posts")
                .selected(format!("main.inbox.posts.{picked}"))
                .children(
                    self.rows.iter().enumerate().map(|(i, r)| inbox::inbox_item::<Click>(r.category, r.unread, &r.title, &r.who, &r.time).key(i + self.first)),
                )
                .on_select(move |id| Click { epoch, action: id.rsplit('.').next().and_then(|n| n.parse().ok()).map_or(Action::Return, Action::Pick) })
                .into()
        } else {
            App::inbox_empty_node(self.waiting)
        };
        let mut nav = ui::row().key("nav");
        if self.total > self.rows.len() {
            nav = nav.child(ui::button("Previous").on_click(self.click(Action::Page(-1)))).child(ui::button("Next").on_click(self.click(Action::Page(1))));
        }
        let mut proof = ui::row().key("actions");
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
            tabs.into(),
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
    socket: Stream,
}

impl<S: Serialize + Send + 'static, R: DeserializeOwned + Send + 'static> Link<S, R> {
    fn start(socket: Stream, wake: Option<tern_sdk::Waker>) -> io::Result<Self> {
        let (send, outgoing) = mpsc::sync_channel(1);
        let (incoming, recv) = mpsc::sync_channel(16);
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
        Ok(Self { send, recv, socket })
    }
}

impl<S, R> Drop for Link<S, R> {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        #[cfg(not(unix))]
        let _ = ipc::shutdown_write(&self.socket);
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
