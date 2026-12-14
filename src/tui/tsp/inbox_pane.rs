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
    Input(Box<Input<Msg>>, Option<String>),
}

pub(super) struct Frame {
    view: View<Msg>,
    reply: Option<String>,
    selection: u64,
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

pub(super) fn close_pane(app: &mut App, pane: &mut Option<Pane>) {
    *pane = None;
    app.surface.inbox_opening = false;
    app.surface.inbox_beside = false;
}

type SdkResult = Result<(), tern_sdk::Error>;

fn send_event(events: &SyncSender<Event>, mut event: Event, cancelled: &dyn Fn() -> bool, wake: &dyn Fn()) -> bool {
    while !cancelled() {
        match events.try_send(event) {
            Ok(()) => {
                wake();
                return true;
            }
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(pending)) => {
                // Keep the input in order even when typing outruns a frame.
                wake();
                thread::sleep(TICK);
                event = pending;
            }
        }
    }
    false
}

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
    let send = |event| send_event(events, event, cancelled, wake);
    if !send(Event::Ready) {
        return Ok(());
    }
    let mut focused = None;
    let mut selection = None;
    while !cancelled() && s.is_open(sf) {
        match frames.try_recv() {
            Ok(frame) => {
                s.render(sf, frame.view)?;
                if selection != Some(frame.selection) {
                    selection = Some(frame.selection);
                    // A list selection is an explicit editor change. A
                    // newer reply in that thread cannot rebind raw keys.
                    focused = frame.reply;
                    if let Some(id) = &focused {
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
                Input::Event(tern_sdk::Event::Focus(focus)) => focused = Some(focus.id),
                event @ (Input::Key(_) | Input::Msg(..)) => {
                    // Tern can report a click in the editor as a caret edit.
                    // An unaddressed raw Enter uses that editor, not a
                    // newly drawn recipient it did not come from.
                    if let Input::Msg(Msg::Edit(..), ev) = &event {
                        focused = ev.id().map(str::to_owned);
                    }
                    let editor = match &event {
                        Input::Key(key) if key.is("enter") => focused.clone(),
                        _ => None,
                    };
                    if !send(Event::Input(Box::new(event), editor)) {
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
    /// Changes when the person opens or leaves a conversation.
    selection: u64,
    seen: Option<(usize, usize, usize, u64)>,
}

impl Draft {
    pub(super) fn open_popup(&mut self, app: &mut App, pane: &mut Option<Pane>, detached: &mut bool, input: &Input<Msg>) -> bool {
        if (!*detached && pane.is_none()) || !(matches!(input, Input::Msg(Msg::Inbox, _)) || matches!(input, Input::Key(k) if k.is("ctrl+p"))) {
            return false;
        }
        close_pane(app, pane);
        if std::mem::take(detached) {
            self.reopen(app);
        }
        true
    }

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
        let selection = self.selection;
        Some(self.scoped(app, |app| {
            let key = view_key(app);
            let reply = app.replying().map(|e| format!("layer.{key}.reply-{}", e.post));
            Frame { view: View::new().layer([app.inbox_node(row, Some(&key), 48)]), reply, selection }
        }))
    }

    pub(super) fn input(&mut self, app: &mut App, input: Input<Msg>, editor: Option<&str>) -> (bool, Effect) {
        self.seen = None;
        let before = app.reading;
        let out = self.input_one(app, input, editor);
        if app.reading != before {
            self.selection = self.selection.wrapping_add(1);
            app.surface.inbox_history = app.surface.inbox_history.wrapping_add(1);
        }
        out
    }

    fn input_one(&mut self, app: &mut App, input: Input<Msg>, editor: Option<&str>) -> (bool, Effect) {
        let input = match input {
            Input::Msg(_, ref ev) if !current(app, ev.id()) => return (false, Effect::default()),
            Input::Msg(Msg::Goto(i), _) if i < app.entries.len() => return (true, app.on_msg(Msg::Goto(i))),
            Input::Msg(msg @ (Msg::Plan(_) | Msg::PlanApprove(_) | Msg::PlanBack(_) | Msg::Review(..)), _) => return (false, app.on_msg(msg)),
            input => input,
        };
        self.scoped(app, |app| match input {
            Input::Msg(msg, ev) => match msg {
                Msg::ClosePanel => (true, Effect::default()),
                Msg::Read(None) => {
                    app.input.clear();
                    (false, app.on_msg(Msg::Read(None)))
                }
                Msg::Read(Some(i)) if i < app.entries.len() => (false, app.on_msg(Msg::Read(Some(i)))),
                Msg::Send(text) => {
                    reply(app, ev.id(), &text);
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
                    "enter" if app.reply_index().is_some() && key.is("enter") => {
                        let text = app.input.text().to_owned();
                        reply(app, editor, &text);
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

fn reply(app: &mut App, editor: Option<&str>, text: &str) {
    let text = text.trim();
    if text.is_empty() || crate::harness::sign_in::Provider::is_return_address(text) {
        return;
    }
    let Some(entry) = app.replying() else { return };
    if !current(app, editor) || editor.and_then(|id| id.rsplit_once(".reply-")?.1.parse::<i64>().ok()) != Some(entry.post) {
        return;
    }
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
    use super::super::tests::Fake;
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

    fn conversation() -> (App, Draft) {
        let mut app = fixture();
        let mut draft = Draft::default();
        draft.detach(&mut app);
        app.surface.inbox_beside = true;
        let index = app.inbox()[0].0;
        let id = format!("layer.{}.posts", view_key(&app));
        draft.input(&mut app, click(Msg::Read(Some(index)), &id), None);
        draft.prompt.set("draft".into());
        (app, draft)
    }

    fn answer(app: &mut App, id: i64) {
        app.posted(Posted {
            id,
            author: "alice".into(),
            kind: "answer".into(),
            body: "@robin re #2: a different author".into(),
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }

    fn sdk_send(frame: Frame, editor: &str) -> Input<Msg> {
        let event = serde_json::json!({"ev":"send", "sf":"s1", "id":editor, "text":"draft"});
        let terminal = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut sdk = Session::with_terminal(terminal, super::super::options().record(None)).unwrap().unwrap();
        let surface = sdk.open(SurfaceOptions::screen()).unwrap();
        sdk.render(surface, frame.view).unwrap();
        sdk.next(Some(Duration::ZERO)).unwrap().unwrap()
    }

    #[test]
    fn changing_the_author_rejects_both_a_queued_sdk_send_and_raw_enter() {
        for raw in [false, true] {
            let (mut app, mut draft) = conversation();
            let first = draft.frame(&mut app).unwrap();
            let bob = first.reply.clone().unwrap();
            let selection = first.selection;
            assert!(bob.ends_with(".reply-2"));
            let old_send = if raw { Input::Key(tern_sdk::Key::named("enter")) } else { sdk_send(first, &bob) };
            if !raw {
                assert!(matches!(&old_send, Input::Msg(Msg::Send(text), _) if text == "draft"));
            }
            answer(&mut app, 3);
            let updated = draft.frame(&mut app).unwrap();
            assert_eq!(updated.selection, selection);
            let alice = updated.reply.clone().unwrap();
            assert!(alice.ends_with(".reply-3"));
            let (sent, output) = mpsc::channel();
            app.hub.set_listener(sent);
            draft.input(&mut app, old_send, raw.then_some(bob.as_str()));
            assert!(output.try_recv().is_err());
            assert_eq!(draft.prompt.text(), "draft");
            let new_send = if raw { Input::Key(tern_sdk::Key::named("enter")) } else { sdk_send(updated, &alice) };
            draft.input(&mut app, new_send, raw.then_some(alice.as_str()));
            assert!(output.try_recv().unwrap().body.starts_with("@alice re #3 "));
            assert!(draft.prompt.is_empty());
        }
    }

    #[test]
    fn a_failed_post_does_not_consume_the_enter_draft() {
        let (mut app, mut draft) = conversation();
        let editor = draft.frame(&mut app).unwrap().reply.unwrap();
        app.hub.write(|s| s.exec("ALTER TABLE messages RENAME TO offline_messages")).unwrap();
        draft.input(&mut app, Input::Key(tern_sdk::Key::named("enter")), Some(&editor));
        assert_eq!(draft.prompt.text(), "draft");
        assert!(app.entries.last().unwrap().text.contains("database error"));
    }

    #[test]
    fn replies_to_the_side_conversation_are_read_only_while_open() {
        let (mut app, _) = conversation();
        answer(&mut app, 3);
        assert!(!app.unread.contains(&(app.entries.len() - 1)));
        close_pane(&mut app, &mut None);
        answer(&mut app, 4);
        assert!(app.unread.contains(&(app.entries.len() - 1)));
    }

    #[test]
    fn envelope_and_ctrl_p_move_the_open_side_draft_to_the_popup() {
        let ctrl_p = tern_sdk::Key { ctrl: true, ..tern_sdk::Key::named("p") };
        for input in [click(Msg::Inbox, "dock.envelope"), Input::Key(ctrl_p)] {
            let (mut app, mut draft) = conversation();
            app.input.set("main prompt".into());
            let stop = Arc::new(AtomicBool::new(false));
            let mut pane = Some(Pane { stopped: stop.clone(), frames: mpsc::sync_channel(1).0, events: mpsc::sync_channel(1).1, next: None, ready: true });
            let mut detached = true;
            assert!(draft.open_popup(&mut app, &mut pane, &mut detached, &input));
            assert!(stop.load(Ordering::Acquire) && pane.is_none() && !detached && !app.surface.inbox_beside);
            assert!(matches!(app.panel, Some((Panel::Inbox, _))));
            assert_eq!(app.input.text(), "draft");
            assert_eq!(app.surface.draft.as_deref(), Some("main prompt"));
        }
    }

    #[test]
    fn a_full_input_queue_keeps_the_key_or_stops_on_cancel() {
        for cancel in [false, true] {
            let (tx, rx) = mpsc::sync_channel(1);
            assert!(tx.try_send(Event::Ready).is_ok());
            let stopped = std::cell::Cell::new(false);
            let first = std::cell::Cell::new(true);
            let key = Input::Key(tern_sdk::Key::named("enter"));
            let sent = send_event(&tx, Event::Input(Box::new(key), None), &|| stopped.get(), &|| {
                if first.replace(false) {
                    if cancel {
                        stopped.set(true);
                    } else {
                        assert!(matches!(rx.try_recv(), Ok(Event::Ready)));
                    }
                }
            });
            assert_eq!(sent, !cancel);
            if cancel {
                assert!(matches!(rx.try_recv(), Ok(Event::Ready)));
            } else {
                assert!(matches!(rx.try_recv(), Ok(Event::Input(key, _)) if matches!(&*key, Input::Key(k) if k.is("enter"))));
            }
            assert!(rx.try_recv().is_err());
        }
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
        draft.input(&mut app, click(Msg::Read(Some(index)), &previous), None);
        assert!(app.reading.is_none());
        draft.input(&mut app, click(Msg::Read(Some(index)), &next), None);
        assert_eq!(app.reading, Some(index));
        draft.input(&mut app, click(Msg::Read(None), &next), None);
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
        draft.input(&mut app, click(Msg::Read(Some(index)), &id), None);
        assert!(draft.frame(&mut app).is_some());
        assert!(draft.frame(&mut app).is_none());
        let paste = tern_sdk::Key { name: "paste".into(), text: Some("draft".into()), ..Default::default() };
        draft.input(&mut app, Input::Key(paste), None);
        assert_eq!(app.input.text(), "original");
        assert!(draft.frame(&mut app).is_some());
        let id = format!("layer.{}.end", view_key(&app));
        assert!(draft.input(&mut app, click(Msg::ClosePanel, &id), None).0);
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
