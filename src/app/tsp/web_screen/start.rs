//! The surface of a start screen (setup, first commit, trust): in Tern's own
//! session, or on an attached page that a reload may replace.

use super::*;
use tern_sdk::Surface;

const TICK: Duration = Duration::from_millis(50);

pub(in crate::app) struct StartScreen<'a> {
    host: Host<'a>,
    title: &'static str,
    surface: Option<Surface>,
    head: Head,
    focused: Option<&'static str>,
}

/// The parts of the shared start or in-session dialog, in reading order.
pub(in crate::app) struct StartDialog<'a, M = Msg> {
    pub title: &'a str,
    pub context: Option<Node<M>>,
    pub notice: Option<StartNotice<'a>>,
    pub content: Vec<Node<M>>,
    pub main: Option<ui::Button<M>>,
    /// The main action ends work that no key takes back.
    pub danger: bool,
    pub secondary: Vec<ui::Button<M>>,
    pub exit: ui::Button<M>,
    pub foot: Option<&'a str>,
    pub wide: bool,
}

pub(in crate::app) struct StartNotice<'a> {
    pub title: &'a str,
    pub next: &'a str,
    pub detail: Option<&'a str>,
}

/// What a step's view shows beside the step.
#[derive(Default)]
pub(in crate::app) struct Head {
    /// The logo's blob.
    pub(in crate::app) logo: Option<String>,
    project: Option<String>,
}

impl Head {
    /// The project's path as a dialog context line.
    pub(in crate::app) fn project(&self) -> Option<Node<Msg>> {
        self.project.as_ref().map(|path| ui::text(path.as_str()).key("project").role("collab.setup.project").into())
    }
}

enum Host<'a> {
    Tern(&'a mut Session<Msg>),
    Page(Page<'a>),
}

struct Page<'a> {
    inbox: &'a WebScreenInbox,
    stop: &'a AtomicBool,
    /// The step's own surface id: an ack or a click for another step's
    /// surface does not reach it.
    id: &'static str,
    live: Option<Box<Live>>,
}

/// The page that shows the step now.
struct Live {
    generation: u64,
    session: Session<Msg>,
    frames: frames::Frames,
    terminal: Shared,
    wake: Wake,
    typed: Typed,
}

pub(in crate::app) enum StartInput {
    Input(Box<Input<Msg>>),
    Idle,
    /// A new page shows nothing yet, or the page waits for the number of
    /// its last input: draw the step again.
    Redraw,
    /// Tern's pane closed.
    Closed,
}

impl<'a> StartScreen<'a> {
    /// The role of a card over the session.
    pub(in crate::app) const OVERLAY: &'static str = "collab.setup.dialog.overlay";

    pub(in crate::app) fn tern(session: &'a mut Session<Msg>, title: &'static str) -> Self {
        Self::new(Host::Tern(session), title)
    }

    /// `stop` ends the step with an `Interrupted` error, also while no page
    /// is attached.
    pub(in crate::app) fn page(inbox: &'a WebScreenInbox, stop: &'a AtomicBool, title: &'static str, id: &'static str) -> Self {
        Self::new(Host::Page(Page { inbox, stop, id, live: None }), title)
    }

    fn new(host: Host<'a>, title: &'static str) -> Self {
        Self { host, title, surface: None, head: Head::default(), focused: None }
    }

    /// A `head` adds the brand. Both forms use the same body and actions.
    pub(in crate::app) fn dialog(head: Option<&Head>, parts: StartDialog<'_>) -> View<Msg> {
        // Tern flattens the main column. Keep the styled card inside it.
        View::new().main(ui::col().child(Self::card(head, parts, true)))
    }

    pub(in crate::app) fn overlay<M: Clone + Send + Sync + 'static>(key: &str, parts: StartDialog<'_, M>, close: M, web: bool) -> Node<M> {
        ui::overlay()
            .key(key.to_owned())
            .role(Self::OVERLAY)
            .aria(parts.title)
            .size(ui::OverlaySize::Md)
            .modal(true)
            .on_action("close", close)
            .child(Self::card(None, parts, web))
            .into()
    }

    pub(in crate::app) fn notice<M>(notice: StartNotice<'_>) -> ui::Col<M> {
        ui::col()
            .key("notice")
            .role("collab.setup.notice")
            .child(ui::text(notice.title).key("title").role("collab.setup.notice.title"))
            .child(ui::text(notice.next).key("next"))
            .children(notice.detail.map(|detail| ui::text(detail).key("detail").role("collab.setup.notice.detail")))
    }

    pub(in crate::app) fn card<M: Clone + Send + Sync + 'static>(head: Option<&Head>, parts: StartDialog<'_, M>, web: bool) -> ui::Col<M> {
        let role = if parts.wide { "collab.setup.dialog.wide" } else { "collab.setup.dialog" };
        let brand = head.map(|head| super::super::brand(ui::col().key("brand").role("collab.setup.brand"), head.logo.as_ref()));
        let notice = parts.notice.map(Self::notice);
        let main = if parts.danger { ui::ButtonVariant::Danger } else { ui::ButtonVariant::Primary };
        let tail = super::super::buttons_row("tail")
            .role("collab.setup.actions.tail")
            .children(parts.secondary)
            .child(parts.exit.role(screen_role!(web, "dialog.exit")).variant(ui::ButtonVariant::Quiet));
        let actions = super::super::buttons_row("actions").role("collab.setup.actions").children(parts.main.map(|button| button.variant(main))).child(tail);
        let body = ui::col()
            .key("step")
            .child(ui::text(parts.title).key("title").role("collab.setup.title"))
            .children(parts.context.map(|context| ui::col().key("context").role("collab.setup.context").child(context)))
            .children(notice)
            .children(parts.content)
            .child(actions)
            .children(parts.foot.map(|foot| ui::text(foot).key("model-note").role("collab.setup.note")));
        ui::col().key("setup").role(role).children(brand).child(body)
    }

    pub(in crate::app) fn with_project(mut self, root: &Path) -> Self {
        self.head.project = Some(root.display().to_string());
        self
    }

    /// Tern may run on another machine; a page opens links on this one.
    pub(in crate::app) fn in_tern(&self) -> bool {
        matches!(self.host, Host::Tern(_))
    }

    /// Ends the step from outside, for work that runs between two inputs.
    pub(in crate::app) fn stop(&self) -> Option<&'a AtomicBool> {
        match &self.host {
            Host::Tern(_) => None,
            Host::Page(page) => Some(page.stop),
        }
    }

    /// Draw the step whole. `field` gets the keys when another field had
    /// them before. With no page attached it draws nothing: `next` asks
    /// again when one comes.
    pub(in crate::app) fn render(&mut self, view: impl FnOnce(&Head) -> View<Msg>, field: Option<&'static str>) -> io::Result<()> {
        let drawn = self.draw(view, field);
        match &mut self.host {
            Host::Tern(_) => super::super::frames::drawn(drawn),
            Host::Page(page) => {
                // a page that takes no frame is gone
                if drawn.is_err() {
                    page.live = None;
                }
                Ok(())
            }
        }
    }

    fn draw(&mut self, view: impl FnOnce(&Head) -> View<Msg>, field: Option<&'static str>) -> Result<(), tern_sdk::Error> {
        let (session, options, typed) = match &mut self.host {
            Host::Tern(session) => (&mut **session, SurfaceOptions::screen().role(screen_role!(false, "session")), None),
            Host::Page(page) => match &mut page.live {
                Some(live) if !live.typed.open => {
                    (&mut live.session, SurfaceOptions::screen().id(page.id).role(screen_role!(true, "session")), Some(&live.typed))
                }
                _ => return Ok(()),
            },
        };
        let sf = match self.surface {
            Some(sf) => sf,
            None => {
                self.head.logo = super::super::logo_blob(session);
                let sf = session.open(options.title(self.title))?;
                session.stylesheet(sf, "collab", Some(super::super::SHEET))?;
                self.surface = Some(sf);
                sf
            }
        };
        let mut view = view(&self.head);
        // these screens have no dock
        if let Some(typed) = typed
            && let [Some(main), ..] = view.regions()
        {
            let main = typed.on(main.clone());
            view = view.main(main);
        }
        session.render(sf, view)?;
        if std::mem::replace(&mut self.focused, field) != field && field.is_some() {
            session.focus(sf, field)?;
        }
        Ok(())
    }

    /// The next input, after at most a tick.
    pub(in crate::app) fn next(&mut self) -> io::Result<StartInput> {
        let page = match &mut self.host {
            Host::Tern(session) => {
                return match session.next(Some(TICK)) {
                    Ok(Some(Input::Event(super::super::Event::Gone(_)))) if self.surface.is_some_and(|sf| !session.is_open(sf)) => Ok(StartInput::Closed),
                    Ok(Some(input)) => Ok(StartInput::Input(Box::new(input))),
                    Ok(None) => Ok(StartInput::Idle),
                    Err(tern_sdk::Error::InputClosed) => Ok(StartInput::Closed),
                    Err(e) => Err(io::Error::other(e)),
                };
            }
            Host::Page(page) => page,
        };
        if page.stop.load(Ordering::Acquire) {
            // `close` gives the page back: its owner then says why it ends.
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        if page.live.as_ref().is_none_or(|live| !page.inbox.current(live.generation)) {
            page.live = None;
            let peer = page.inbox.slot().peer.take();
            let Some(peer) = peer else {
                thread::sleep(TICK);
                return Ok(StartInput::Idle);
            };
            page.live = Live::connect(peer);
            (self.surface, self.head.logo, self.focused) = (None, None, None);
            return Ok(if page.live.is_some() { StartInput::Redraw } else { StartInput::Idle });
        }
        let Some(live) = &mut page.live else { return Ok(StartInput::Idle) };
        let input = live.session.next(Some(TICK));
        if !page.inbox.current(live.generation) {
            return Ok(StartInput::Idle);
        }
        if let Ok(Some(input)) = &input
            && let Some(new) = live.typed.take(input)
        {
            return Ok(if new { StartInput::Redraw } else { StartInput::Idle });
        }
        match input {
            // a key typed before the page drew this step answers nothing
            Ok(Some(_)) if live.frames.seen(page.id).is_none_or(|seen| seen.acked == 0) => Ok(StartInput::Idle),
            Ok(Some(input)) => Ok(StartInput::Input(Box::new(input))),
            Ok(None) => Ok(StartInput::Idle),
            // the person may load the page again
            Err(_) => {
                page.live = None;
                Ok(StartInput::Idle)
            }
        }
    }

    pub(in crate::app) fn write_raw(&mut self, bytes: &[u8]) {
        let session = match &mut self.host {
            Host::Tern(session) => &mut **session,
            Host::Page(Page { live: Some(live), .. }) => &mut live.session,
            Host::Page(_) => return,
        };
        let _ = session.write_raw(bytes);
    }

    /// The step ended. The connection goes on to the next screen.
    pub(in crate::app) fn close(self) -> io::Result<()> {
        match self.host {
            Host::Tern(session) => match self.surface.filter(|sf| session.is_open(*sf)) {
                Some(sf) => session.close_surface(sf, false).map_err(io::Error::other),
                None => Ok(()),
            },
            Host::Page(Page { inbox, live, .. }) => {
                if let Some(live) = live {
                    let Live { generation, session, terminal, wake, .. } = *live;
                    if session.close().is_ok() {
                        inbox.give_back(Peer { generation, terminal: Box::new(terminal), wake });
                    }
                }
                Ok(())
            }
        }
    }
}

impl Live {
    fn connect(peer: Peer) -> Option<Box<Self>> {
        let Peer { generation, terminal, wake } = peer;
        let waker = terminal.waker();
        let terminal = Shared(Arc::new(Mutex::new(terminal)));
        let frames = frames::Frames::default();
        let transport = Transport(Box::new(terminal.clone()), waker);
        let session = Session::with_terminal(frames::Counted::new(transport, frames.clone()), super::super::options().record(None)).ok()??;
        Some(Box::new(Self { generation, session, frames, terminal, wake, typed: Typed::default() }))
    }
}

/// A page's terminal that outlives the session of one step.
#[derive(Clone)]
struct Shared(Arc<Mutex<Box<dyn Terminal + Send>>>);

impl Shared {
    fn terminal(&self) -> MutexGuard<'_, Box<dyn Terminal + Send>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Terminal for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.terminal().write(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        self.terminal().read(buf, timeout)
    }

    fn modes(&mut self, paste: bool, kitty: bool) {
        self.terminal().modes(paste, kitty);
    }

    fn restore(&mut self) -> io::Result<()> {
        // the next screen uses it
        Ok(())
    }

    fn waker(&self) -> Option<Waker> {
        self.terminal().waker()
    }
}
