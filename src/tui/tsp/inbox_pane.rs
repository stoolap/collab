//! Tern owns the split. The helper in that split owns only a TTY. The
//! same Tern SDK session code reconciles the main and remote views.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tern_sdk::{Input, Session, SurfaceOptions, View, Waker};

use super::{App, Effect, Msg, Panel};
use crate::runtime::{inbox, server::Server};
use crate::tui::prompt::Prompt;

const COMMAND: &str = "inbox-pane";
const TICK: Duration = Duration::from_millis(10);

pub fn child(path: &Path) -> io::Result<()> {
    let result = inbox::connect(path, &AtomicBool::new(false)).and_then(inbox::relay);
    if let Some(id) = parent_id() {
        let _ = control(["close", &id.to_string()], &|| false);
    }
    result.map_err(|_| io::Error::other("The My messages connection closed."))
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
        let Ok(proc) = serde_json::from_slice::<serde_json::Value>(json) else { return false };
        let Some(argv) = proc.pointer("/foreground/argv").and_then(serde_json::Value::as_array) else { return false };
        argv.iter().map(serde_json::Value::as_str).eq([self.executable.to_str(), Some(COMMAND), self.permit.to_str()])
    }
}

pub(super) enum Event {
    Ready,
    Input(Box<Input<Msg>>),
}

pub(super) struct Frame {
    view: View<Msg>,
    reply: Option<String>,
}

pub(super) struct Pane {
    stopped: Arc<AtomicBool>,
    frames: SyncSender<Frame>,
    events: Receiver<Event>,
    next: Option<Frame>,
    pub(super) ready: bool,
}

impl Pane {
    pub(super) fn launch(server: &Server, wake: Option<Waker>, stop: Arc<AtomicU64>) -> io::Result<Self> {
        let parent = parent_id().ok_or_else(|| io::Error::other("Missing Tern block."))?;
        let executable = crate::platform::paths::exe()?;
        let invite = server.invite_inbox()?;
        let launch = Launch { parent, executable, permit: invite.path().to_owned() };
        let (frames, views) = mpsc::sync_channel(1);
        let (events, input) = mpsc::sync_channel(32);
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = stopped.clone();
        let generation = stop.load(Ordering::Acquire);
        thread::Builder::new().name("inbox-pane".into()).spawn(move || {
            let wake = || {
                if let Some(w) = &wake {
                    w.wake();
                }
            };
            let cancelled = || cancel.load(Ordering::Acquire) || stop.load(Ordering::Acquire) != generation;
            if let Some(id) = launch.open(&cancelled) {
                let mut invite = invite;
                while !cancelled() {
                    match invite.try_accept() {
                        Ok(Some(stream)) => {
                            let _ = serve(stream, cancel.clone(), &cancelled, &views, &events, &wake);
                            break;
                        }
                        Ok(None) => thread::sleep(TICK),
                        Err(_) => break,
                    }
                }
                drop(invite);
                let generation = stop.load(Ordering::Acquire);
                launch.close(id, &|| stop.load(Ordering::Acquire) != generation);
            }
            drop(events);
            wake();
        })?;
        Ok(Self { stopped, frames, events: input, next: None, ready: false })
    }

    pub(super) fn event(&self) -> Result<Event, TryRecvError> {
        self.events.try_recv()
    }

    pub(super) fn frame(&mut self, frame: Option<Frame>) {
        if let Some(frame) = frame {
            self.next = Some(frame);
        }
        if let Some(frame) = self.next.take()
            && let Err(TrySendError::Full(frame)) = self.frames.try_send(frame)
        {
            self.next = Some(frame);
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

type SdkResult = Result<(), tern_sdk::Error>;

fn serve(
    stream: crate::runtime::ipc::Stream,
    stop: Arc<AtomicBool>,
    cancelled: &dyn Fn() -> bool,
    frames: &Receiver<Frame>,
    events: &SyncSender<Event>,
    wake: &dyn Fn(),
) -> SdkResult {
    let terminal = inbox::Terminal::new(stream, stop)?;
    let Some(mut s) = Session::with_terminal(terminal, super::options().record(None))? else { return Ok(()) };
    let sf = s.open(SurfaceOptions::screen().title("My messages"))?;
    s.stylesheet(sf, "collab", Some(super::SHEET))?;
    let send = |event| {
        if events.try_send(event).is_err() {
            return false;
        }
        wake();
        true
    };
    if !send(Event::Ready) {
        return Ok(());
    }
    let mut reply = None;
    while !cancelled() && s.is_open(sf) {
        match frames.try_recv() {
            Ok(frame) => {
                s.render(sf, frame.view)?;
                if reply != frame.reply {
                    reply = frame.reply;
                    if let Some(id) = &reply {
                        s.focus(sf, Some(id))?;
                    }
                }
                wake();
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        if let Some(event) = s.next(Some(TICK))? {
            match event {
                Input::Key(key) if key.is("ctrl+c") => break,
                event @ (Input::Key(_) | Input::Msg(..)) => {
                    if !send(Event::Input(Box::new(event))) {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Keeps the active Inbox selection and reply separate from the main
/// composer's prompt. The view and event methods are the original Inbox's.
#[derive(Default)]
pub(super) struct Draft {
    prompt: Prompt,
    row: u16,
    seen: Option<(usize, usize, usize, u64)>,
}

impl Draft {
    pub(super) fn detach(&mut self, app: &mut App) {
        self.seen = None;
        self.row = app.panel.take().filter(|p| p.0 == Panel::Inbox).map_or(0, |p| p.1);
        if let Some(main) = app.surface.draft.take() {
            self.prompt = std::mem::take(&mut app.input);
            app.input.set(main);
        }
    }

    pub(super) fn reopen(&mut self, app: &mut App) {
        app.panel = Some((Panel::Inbox, self.row));
        if app.reading.is_some() {
            app.surface.draft = Some(app.input.take());
            app.input = std::mem::take(&mut self.prompt);
        }
    }

    fn scoped<T>(&mut self, app: &mut App, f: impl FnOnce(&mut App) -> T) -> T {
        let main_panel = app.panel.replace((Panel::Inbox, self.row));
        let main_saved = app.surface.draft.take();
        std::mem::swap(&mut self.prompt, &mut app.input);
        let out = f(app);
        std::mem::swap(&mut self.prompt, &mut app.input);
        if let Some((Panel::Inbox, row)) = app.panel {
            self.row = row;
            app.panel = main_panel;
        }
        // App::read sets aside the draft of the composer when opening a
        // reply. The main composer is already set aside by this scope.
        app.surface.draft = main_saved;
        out
    }

    pub(super) fn frame(&mut self, app: &mut App) -> Option<Frame> {
        let stamp = (app.entries.len(), app.unread.len(), app.ghosts.len(), app.surface.inbox_history);
        if self.seen.replace(stamp) == Some(stamp) {
            return None;
        }
        let row = self.row;
        Some(self.scoped(app, |app| {
            let key = view_key(app);
            let reply = app.reply_index().filter(|&i| !app.inbox_failure(i)).map(|_| format!("layer.{key}.reply"));
            Frame { view: View::new().layer([app.inbox_node(row, Some(&key), 48)]), reply }
        }))
    }

    pub(super) fn input(&mut self, app: &mut App, input: Input<Msg>) -> (bool, Effect) {
        self.seen = None;
        let before = app.reading;
        let out = self.input_one(app, input);
        if app.reading != before {
            app.surface.inbox_history = app.surface.inbox_history.wrapping_add(1);
        }
        out
    }

    fn input_one(&mut self, app: &mut App, input: Input<Msg>) -> (bool, Effect) {
        let input = match input {
            Input::Msg(_, ref ev) if !current(app, ev.id()) => return (false, Effect::default()),
            Input::Msg(Msg::Goto(i), _) if i < app.entries.len() => return (true, app.on_msg(Msg::Goto(i))),
            Input::Msg(msg @ (Msg::Plan(_) | Msg::PlanApprove(_) | Msg::PlanBack(_) | Msg::Review(..)), _) => return (false, app.on_msg(msg)),
            input => input,
        };
        self.scoped(app, |app| match input {
            Input::Msg(msg, _) => match msg {
                Msg::ClosePanel => (true, Effect::default()),
                Msg::Read(None) => {
                    app.input.clear();
                    (false, app.on_msg(Msg::Read(None)))
                }
                Msg::Read(Some(i)) if i < app.entries.len() => (false, app.on_msg(Msg::Read(Some(i)))),
                Msg::Send(text) => {
                    reply(app, &text);
                    (false, Effect::default())
                }
                msg @ (Msg::Edit(..) | Msg::Copy(_) | Msg::Suggest(_) | Msg::Unsuggest(_)) => (false, app.on_msg(msg)),
                _ => (false, Effect::default()),
            },
            Input::Key(key) => {
                match key.name.as_str() {
                    "escape" if app.reply_index().is_none() => return (true, Effect::default()),
                    "escape" => {
                        app.input.clear();
                        app.read(None);
                    }
                    "enter" if app.reply_index().is_some() && !key.alt && !key.shift => {
                        let text = app.input.take();
                        reply(app, &text);
                    }
                    _ if app.reply_index().is_none() => list_key(app, &key),
                    _ if app.reply_index().is_some_and(|i| !app.inbox_failure(i)) => edit(&mut app.input, key),
                    _ => {}
                }
                (false, Effect::default())
            }
            _ => (false, Effect::default()),
        })
    }
}

fn view_key(app: &App) -> String {
    format!("inbox-{}-{}", app.surface.inbox_history, app.reading.map_or(0, |i| i + 1))
}

fn current(app: &App, id: Option<&str>) -> bool {
    let key = view_key(app);
    id.and_then(|id| id.strip_prefix("layer.")).and_then(|id| id.strip_prefix(&key)).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn list_key(app: &mut App, key: &tern_sdk::Key) {
    let Some((Panel::Inbox, row)) = app.panel else { return };
    let pick = if key.is("up") {
        row.saturating_sub(1)
    } else if key.is("pageup") {
        row.saturating_sub(10)
    } else if key.is("down") || key.is("pagedown") {
        row.saturating_add(if key.is("down") { 1 } else { 10 }).min(app.inbox().len().saturating_sub(1) as u16)
    } else {
        if key.is("enter") {
            app.read(app.inbox().get(row as usize).map(|item| item.0));
        }
        return;
    };
    app.panel = Some((Panel::Inbox, pick));
}

fn edit(prompt: &mut Prompt, key: tern_sdk::Key) {
    if key.is("meta+a") {
        prompt.select_all();
        return;
    }
    if let Some(event) = super::key_event(&key)
        && prompt.consume_key_selection(event)
    {
        return;
    }
    match key.name.as_str() {
        "backspace" => prompt.backspace(),
        "delete" => prompt.delete(),
        "left" => prompt.left(),
        "right" => prompt.right(),
        "home" => prompt.home(),
        "end" => prompt.end(),
        "up" => {
            prompt.up();
        }
        "down" => {
            prompt.down();
        }
        "enter" if key.alt || key.shift => prompt.insert('\n'),
        _ if !key.ctrl && !key.meta => {
            if let Some(text) = key.text {
                prompt.insert_str(&text);
            }
        }
        _ => {}
    }
}

fn reply(app: &mut App, text: &str) {
    let text = text.trim();
    if text.is_empty() || crate::harness::sign_in::Provider::is_return_address(text) {
        return;
    }
    let Some(entry) = app.replying() else { return };
    let who = &app.opts.human;
    let body = crate::runtime::hub::reply(&entry.who, entry.post, &entry.detail, who, text);
    if let Err(e) = app.hub.post(who, "say", &body) {
        app.error(format!("database error: {e}"));
    } else {
        app.input.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::Posted;
    use crate::tui::tests::app;

    fn fixture() -> App {
        let mut app = app();
        app.tern = true;
        for id in 1..=2 {
            app.posted(Posted {
                id,
                author: "bob".into(),
                kind: "answer".into(),
                body: format!("@robin reply {id}"),
                mentions: vec!["robin".into()],
                about: Default::default(),
            });
        }
        app.panel = Some((Panel::Inbox, 0));
        app
    }

    fn click(msg: Msg, id: &str) -> Input<Msg> {
        Input::Msg(msg, tern_sdk::Event::decode(serde_json::json!({"ev": "action", "id": id, "act": "click"}).as_object().unwrap().clone()))
    }

    #[test]
    fn old_row_events_do_not_open_a_different_conversation_after_trim() {
        let mut app = fixture();
        let mut draft = Draft::default();
        draft.detach(&mut app);
        app.surface.inbox_beside = true;
        let previous = format!("layer.{}.posts", view_key(&app));
        app.drop_oldest(1);
        let next = format!("layer.{}.posts", view_key(&app));
        let index = app.inbox()[0].0;
        draft.input(&mut app, click(Msg::Read(Some(index)), &previous));
        assert!(app.reading.is_none());
        draft.input(&mut app, click(Msg::Read(Some(index)), &next));
        assert_eq!(app.reading, Some(index));
        draft.input(&mut app, click(Msg::Read(None), &next));
        assert_eq!(app.reading, Some(index));
    }

    #[test]
    fn a_closed_side_block_keeps_the_reply_and_does_not_change_the_main_prompt() {
        let mut app = fixture();
        let mut draft = Draft::default();
        app.input.set("original".into());
        draft.detach(&mut app);
        let id = format!("layer.{}.posts", view_key(&app));
        let index = app.inbox()[0].0;
        draft.input(&mut app, click(Msg::Read(Some(index)), &id));
        assert!(draft.frame(&mut app).is_some());
        assert!(draft.frame(&mut app).is_none());
        let paste = tern_sdk::Key { name: "paste".into(), text: Some("draft".into()), ..Default::default() };
        draft.input(&mut app, Input::Key(paste));
        assert_eq!(app.input.text(), "original");
        assert!(draft.frame(&mut app).is_some());
        let id = format!("layer.{}.end", view_key(&app));
        assert!(draft.input(&mut app, click(Msg::ClosePanel, &id)).0);
        draft.reopen(&mut app);
        assert_eq!(app.input.text(), "draft");
        assert_eq!(app.surface.draft.as_deref(), Some("original"));
    }

    #[test]
    fn a_non_tern_popup_does_not_offer_a_split() {
        let mut app = fixture();
        let view = app.inbox_node(0, None, 48).to_json().to_string();
        assert!(!view.contains("Open beside collab"));
        app.surface.inbox_offer = true;
        let view = app.inbox_node(0, None, 48).to_json().to_string();
        assert!(view.contains("Open beside collab"));
        let side = app.inbox_node(0, Some("inbox-0-0"), 48).to_json().to_string();
        assert!(!side.contains("Open beside collab"));
    }
}
