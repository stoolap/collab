//! Local controls for the shared browser screen. The transcript never owns an invite.

use super::*;
use crate::runtime::pairing::Ask;
use crate::web::{AllowedOrigin, Assets, Cause, RestartGuard, RestartState, Server};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;

pub(super) const PLAIN: &str =
    "To use a browser, close this session with /quit. Then run collab web serve in this directory. Your conversation continues there.";
const REMOTE_PLAIN: &str = "This group runs in a terminal that cannot show it in a browser. Close it there with /quit, then run `collab web serve` in its folder. The conversation continues.";
const REMOTE_DESKTOP: &str = "This project is open in Collab Desktop on its own machine, so no browser can connect to it.";
const CODE_GIVEN: &str = "a program on this account got a pairing code for this group, as Collab Desktop does over SSH. The code works once, for 2 minutes.";
const RECORDING: &str = "This session is being recorded (TERN_TSP_RECORD), so Collab does not show a pairing code.";
pub(super) const UPDATE_FAILED: &str = "Browser page not updated";

pub(super) struct Link {
    pub(super) inbox: WebScreenInbox,
    server: Option<Server>,
    restart: Option<RestartState>,
    pub(super) allowed: Option<AllowedOrigin>,
    /// The person's `--port`; a restart keeps the inherited listener instead.
    pub(super) port: Option<u16>,
    worker: Option<Build>,
    /// The person asked for the page and no build has answered yet. A build
    /// for `pairing` alone opens no browser and shows no window.
    asked: bool,
    /// A program on the group's socket waits for a code.
    pairing: Option<Ask>,
    /// When it got one, if the person is not told yet.
    code_given: Option<chrono::DateTime<chrono::Local>>,
    refresh_pending: bool,
    served_tree: Option<String>,
    tried_tree: Option<String>,
    pub(super) warning: Option<String>,
    pub(super) window: Option<Window>,
    pub(super) recording: bool,
    interrupt: Option<crate::mcp::stdio::Interrupt>,
    stdin_closed: bool,
}

struct Build {
    stop: Arc<AtomicBool>,
    result: Receiver<Built>,
    thread: JoinHandle<()>,
    automatic: bool,
}

struct Built {
    tree: Option<String>,
    result: io::Result<Option<Assets>>,
}

impl Built {
    fn error(error: io::Error) -> Self {
        Self { tree: None, result: Err(error) }
    }
}

impl Build {
    fn finish(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

pub(super) enum Window {
    Building,
    Note(String),
    Failed(Cause),
    Invite { address: String, code: String, forwarding: Option<String> },
}

impl App {
    pub(super) fn request_browser(&mut self) {
        if self.commands.local_files.is_some() {
            self.surface.show_notice("This project is open in Collab Desktop.", "This session does not accept browser connections.".into());
            return;
        }
        if self.surface.browser {
            self.surface.show_notice(
                "This browser is connected.",
                "To get a new code, type /web in Tern, or press Enter in the terminal that runs collab web serve.".into(),
            );
            return;
        }
        let Some(link) = &mut self.commands.web else { return self.command_reply(PLAIN.into()) };
        if let Err(error) = link.request(&self.paths.data, self.tx.clone()) {
            link.failed(&error);
        }
    }

    pub(super) fn renew_browser_code(&mut self) {
        if let Some(link) = &mut self.commands.web
            && let Err(error) = link.new_code()
        {
            link.failed(&error);
        }
    }

    /// A program asks on the group's socket. The page may need a build first:
    /// then the code follows when that ends.
    pub(super) fn pairing_asked(&mut self, ask: Ask) {
        match &mut self.commands.web {
            _ if self.commands.local_files.is_some() => no_page(ask, REMOTE_DESKTOP),
            None => no_page(ask, REMOTE_PLAIN),
            Some(link) => link.answer(ask, &self.paths.data, self.tx.clone()),
        }
        self.tell_code_given();
    }

    /// Tells the person, in the conversation and in the terminal of
    /// `collab web serve`, that a program got a code. No member reads it.
    pub(super) fn tell_code_given(&mut self) {
        let Some((link, given)) = self.commands.web.as_mut().and_then(|link| link.code_given.take().map(|given| (link, given))) else { return };
        let at = self.surface.clock(&given.format("%H:%M").to_string());
        let renew = if link.interrupt.is_some() {
            println!("At {at}, {CODE_GIVEN}\nIf this was not you, press Enter: a new code cancels it.");
            "press Enter in the terminal of `collab web serve`"
        } else {
            "type /web in Tern"
        };
        self.info(format!("At {at}, {CODE_GIVEN} If this was not you, {renew}: a new code cancels it."));
    }
}

fn no_page(ask: Ask, why: &str) {
    let _ = ask.answer.send(if ask.code { Err(why.into()) } else { Ok(serde_json::json!({ "web": false, "why": why }).to_string()) });
}

impl Link {
    /// The page's state at once. A code when the page is served, so a build
    /// can come first.
    pub(super) fn answer(&mut self, ask: Ask, data: &Path, wake: Option<mpsc::Sender<Ev>>) {
        if self.recording {
            no_page(ask, RECORDING);
        } else if ask.code {
            self.pairing = Some(ask);
            if !self.give_code()
                && self.worker.is_none()
                && let Err(error) = self.build(data, wake, false)
            {
                self.refuse_code(&error);
            }
        } else {
            let connected = self.server.as_ref().is_some_and(Server::connected);
            // After a restart the old listener waits for the page's build.
            let port = self.server.as_ref().map(Server::port).or_else(|| self.restart.as_ref().map(RestartState::port)).and_then(Result::ok);
            let _ = ask.answer.send(Ok(serde_json::json!({ "web": true, "connected": connected, "port": port }).to_string()));
        }
    }

    pub(super) fn new(terminal: bool, restart: Option<RestartState>) -> Self {
        let interrupt = terminal.then(crate::mcp::stdio::Interrupt::catch);
        let recording = !terminal && crate::platform::run::get().recording;
        Self {
            inbox: WebScreenInbox::default(),
            server: None,
            restart,
            allowed: None,
            port: None,
            worker: None,
            asked: false,
            pairing: None,
            code_given: None,
            refresh_pending: false,
            served_tree: None,
            tried_tree: None,
            warning: None,
            window: None,
            recording,
            interrupt,
            stdin_closed: crate::platform::run::get().remote_start,
        }
    }

    pub(super) fn should_poll(&self) -> bool {
        self.interrupt.is_some() || matches!(self.window, Some(Window::Invite { .. }))
    }

    /// Ctrl+C, or SIGTERM with no terminal.
    pub(super) fn interrupted(&self) -> bool {
        self.interrupt.as_ref().is_some_and(|interrupt| interrupt.flag().load(Ordering::Relaxed)) || crate::platform::proc::terminated()
    }

    pub(super) fn listening(&self) -> bool {
        self.server.is_some()
    }

    pub(super) fn stop_attachment(&self) {
        if let Some(server) = &self.server {
            server.stop_attachment();
        }
    }

    pub(super) fn is_attachment(&self, path: &Path) -> bool {
        self.server.as_ref().is_some_and(|server| server.is_attachment(path))
    }

    pub(super) fn group_closing(&self, restart: bool) {
        if let Some(worker) = &self.worker {
            worker.stop.store(true, Ordering::Relaxed);
        }
        if let Some(server) = &self.server {
            server.group_closing(restart);
        }
    }

    pub(super) fn request(&mut self, data: &Path, wake: Option<mpsc::Sender<Ev>>) -> io::Result<()> {
        if let Some(worker) = &mut self.worker {
            worker.automatic = false;
        } else {
            self.build(data, wake, false)?;
        }
        self.asked = true;
        self.notice(Window::Building);
        Ok(())
    }

    pub(super) fn main_merged(&mut self, root: &Path) {
        #[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
        if self.listening() && super::own_build(root).is_some() {
            self.refresh_pending = true;
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web"))))]
        let _ = root;
    }

    fn build(&mut self, data: &Path, wake: Option<mpsc::Sender<Ev>>, automatic: bool) -> io::Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let data = data.to_owned();
        let keep_serving = self.server.is_some();
        let skip = if automatic { [self.served_tree.clone(), self.tried_tree.clone()] } else { [None, None] };
        let (send, result) = mpsc::sync_channel(1);
        let thread = crate::platform::log::spawn(std::thread::Builder::new().name("collab web build".into()), move || {
            let stopped = || signal.load(Ordering::Relaxed);
            #[cfg(test)]
            let build = |data: &Path, keep_serving, skip, stopped: &dyn Fn() -> bool| match TEST_PAGE.get() {
                Some(page) => Built { tree: None, result: page(stopped).map(Some) },
                None => build(data, keep_serving, skip, stopped),
            };
            let _ = send.send(build(&data, keep_serving, skip, &stopped));
            if let Some(wake) = wake {
                let _ = wake.send(Ev::Redraw);
            }
        })?;
        self.worker = Some(Build { stop, result, thread, automatic });
        Ok(())
    }

    pub(super) fn cancel(&mut self) {
        self.asked = false;
        self.stop_unwanted_build();
        self.window = None;
    }

    /// The waiting program gets no code.
    pub(super) fn stop_pairing(&mut self) {
        self.pairing = None;
        self.stop_unwanted_build();
    }

    fn stop_unwanted_build(&self) {
        if let Some(worker) = &self.worker
            && !worker.automatic
            && !self.asked
            && self.pairing.is_none()
        {
            worker.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Gives the waiting program its code once the page is served. It
    /// replaces the person's own code, so the window with that one closes.
    fn give_code(&mut self) -> bool {
        let Some(server) = &self.server else { return false };
        let Some(ask) = self.pairing.take() else { return false };
        let answer = server.port().and_then(|port| Ok(serde_json::json!({ "code": server.pairing_code()?, "port": port }).to_string()));
        let given = answer.is_ok();
        if ask.answer.send(answer.map_err(|error| error.to_string())).is_ok() && given {
            self.code_given = Some(chrono::Local::now());
        }
        if given && matches!(self.window, Some(Window::Invite { .. })) {
            self.window = None;
        }
        true
    }

    /// Whether a program waited.
    fn refuse_code(&mut self, error: &io::Error) -> bool {
        self.pairing.take().map(|ask| ask.answer.send(Err(error.to_string()))).is_some()
    }

    pub(super) fn new_code(&mut self) -> io::Result<()> {
        if crate::platform::run::get().remote_start {
            return Ok(());
        }
        let Some(server) = &self.server else { return Ok(()) };
        if self.recording {
            self.notice(Window::Note(RECORDING.into()));
            return Ok(());
        }
        let port = server.port()?;
        let address = format!("http://127.0.0.1:{port}/");
        let code = server.pairing_code()?;
        let code = format!("{} {}", &code[..3], &code[3..]);
        let forwarding = crate::platform::run::get().remote.then(|| format!("ssh -L 127.0.0.1:{port}:127.0.0.1:{port} YOUR_SERVER"));
        self.notice(Window::Invite { address, code, forwarding });
        Ok(())
    }

    pub(super) fn update(&mut self, data: &Path, root: &Path, wake: Option<&mpsc::Sender<Ev>>) -> io::Result<bool> {
        if self.interrupt.is_some() && !self.stdin_closed {
            match pressed_enter() {
                Some(true) => self.new_code()?,
                Some(false) => {}
                None => self.stdin_closed = true,
            }
        }
        let mut updated = Ok(false);
        if self.worker.is_some() {
            let asked = self.asked;
            updated = self.finish_build(Some(data), root);
            if self.worker.is_none() {
                updated = self.build_ended(updated, asked, data, wake);
            }
        }
        if self.worker.is_none()
            && std::mem::take(&mut self.refresh_pending)
            && let Err(error) = self.build(data, wake.cloned(), true)
        {
            self.warn_update(&error);
            return updated.map(|_| true);
        }
        if updated? {
            return Ok(true);
        }
        if matches!(self.window, Some(Window::Invite { .. })) && self.server.as_ref().is_some_and(|server| !server.pairing_code_pending()) {
            self.window = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// Answers the program that waited for the build. `asked`: the person
    /// waited too, so an error is also theirs.
    fn build_ended(&mut self, mut updated: io::Result<bool>, asked: bool, data: &Path, wake: Option<&mpsc::Sender<Ev>>) -> io::Result<bool> {
        if let Err(error) = &updated
            && self.refuse_code(error)
            && !asked
        {
            updated = Ok(true);
        }
        let given = self.give_code();
        // A request that came while a stopped build was ending.
        if (self.asked || self.pairing.is_some())
            && let Err(error) = self.build(data, wake.cloned(), false)
        {
            self.asked = false;
            self.refuse_code(&error);
            return Err(error);
        }
        Ok(updated? || given)
    }

    fn finish_build(&mut self, data: Option<&Path>, root: &Path) -> io::Result<bool> {
        if let Some(worker) = &self.worker {
            let result = match worker.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Built::error(Cause::Stopped.error(io::ErrorKind::Other, "The web page builder stopped."))),
            };
            if let Some(result) = result
                && let Some(worker) = self.worker.take()
            {
                let cancelled = worker.stop.load(Ordering::Relaxed);
                let automatic = worker.automatic;
                worker.finish();
                if cancelled {
                    return Ok(false);
                }
                if let Some(tree) = &result.tree {
                    self.tried_tree = Some(tree.clone());
                }
                if automatic {
                    match result.result {
                        Ok(Some(assets)) => {
                            if let Some(server) = &self.server {
                                server.replace_assets(assets);
                            }
                            self.served_tree = result.tree;
                            self.warning = None;
                        }
                        Ok(None) if result.tree.is_none() => return Ok(false),
                        Ok(None) => self.warning = None,
                        Err(error) => self.warn_update(&error),
                    }
                    return Ok(true);
                }
                let asked = std::mem::take(&mut self.asked);
                // If the package cannot load, release the inherited listener too.
                let restart = self.restart.take();
                let Some(assets) = result.result? else {
                    self.new_code()?;
                    return Ok(true);
                };
                self.served_tree = result.tree;
                self.warning = None;
                if let Some(server) = &self.server {
                    if server.replace_assets(assets) {
                        self.notice(Window::Note("The browser page was updated. The connected tab will reload.".into()));
                        return Ok(true);
                    }
                } else if let Some(restart) = restart {
                    self.server = Some(Server::resume(restart, assets, Arc::new(self.inbox.clone()), data, root, self.allowed.clone())?);
                    self.window = None;
                    if self.interrupt.is_some() {
                        self.new_code()?;
                    }
                    return Ok(true);
                } else {
                    self.server = Some(Server::start_with_origin(assets, Arc::new(self.inbox.clone()), data, root, self.allowed.clone(), self.port)?);
                    if !asked {
                        return Ok(true);
                    }
                    if self.interrupt.is_none() && !self.recording {
                        open(self.server.as_ref().and_then(|server| server.port().ok()));
                    }
                }
                self.new_code()?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn warn_update(&mut self, error: &io::Error) {
        crate::log!("collab: automatic web update: {error}");
        let message = "Build failed. The current page still works. Collab tries again after the next web change merges.";
        if self.interrupt.is_some() {
            eprintln!("{UPDATE_FAILED}. {message}");
        } else {
            self.warning = Some(message.into());
        }
    }

    /// The error can hold a program's output: a window shows fixed words and
    /// the log has the error. The terminal of `collab web serve` shows it whole.
    pub(super) fn failed(&mut self, error: &io::Error) {
        if self.interrupt.is_some() {
            println!("{error}");
            return;
        }
        crate::log!("collab: web page: {error}");
        self.window = Some(Window::Failed(Cause::of(error)));
    }

    fn notice(&mut self, window: Window) {
        if self.interrupt.is_some() {
            match window {
                Window::Building => println!("Building the web page…"),
                Window::Note(note) => println!("{note}"),
                Window::Failed(cause) => println!("{}. {}", cause.title(), cause.next()),
                Window::Invite { address, code, forwarding } => {
                    if let Some(forwarding) = forwarding {
                        println!("On your own computer, run: {forwarding}\nThen open {address}");
                    } else {
                        println!("Open {address}");
                    }
                    println!("Pairing code: {code}\nIt works once and expires in 2 minutes.\nPress Enter for a new code. Press Ctrl+C to stop the group.");
                }
            }
        } else {
            self.window = Some(window);
        }
    }

    pub(super) fn handoff(mut self, data: &Path) -> io::Result<Option<RestartGuard>> {
        if let Some(worker) = self.worker.take() {
            worker.finish();
        }
        self.server.take().map(|server| server.prepare_restart(data)).transpose()
    }
}

/// The page a test serves in place of a build. nextest runs each test in its own process.
#[cfg(test)]
pub(super) type TestPage = Box<dyn Fn(&dyn Fn() -> bool) -> io::Result<Assets> + Send + Sync>;
#[cfg(test)]
pub(super) static TEST_PAGE: std::sync::OnceLock<TestPage> = std::sync::OnceLock::new();

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.finish();
        }
    }
}

impl crate::web::Inbox for WebScreenInbox {
    fn reserve(&self) -> u64 {
        self.reserve()
    }

    fn attach(&self, generation: u64, terminal: Box<dyn tern_sdk::term::Terminal + Send>, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
        self.attach(generation, terminal, wake)
    }

    fn starting(&self) -> bool {
        self.starting()
    }
}

#[cfg(unix)]
fn pressed_enter() -> Option<bool> {
    let mut input = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    let mut bytes = [0u8; 256];
    // SAFETY: poll reads one valid descriptor. Only the headless screen reads
    // stdin here, and read writes at most the size of its buffer.
    unsafe {
        if libc::poll(&mut input, 1, 0) <= 0 {
            return Some(false);
        }
        if input.revents & libc::POLLIN == 0 {
            return None;
        }
        let n = libc::read(input.fd, bytes.as_mut_ptr().cast(), bytes.len());
        (n > 0).then(|| bytes[..n as usize].contains(&b'\n'))
    }
}

#[cfg(windows)]
fn pressed_enter() -> Option<bool> {
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};

    // SAFETY: this obtains the console's existing standard input handle.
    windows_input::pressed_enter(unsafe { GetStdHandle(STD_INPUT_HANDLE) })
}

#[cfg(windows)]
mod windows_input {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{GetNumberOfConsoleInputEvents, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW};

    pub(super) fn pressed_enter(input: HANDLE) -> Option<bool> {
        let mut pending = 0;
        // SAFETY: pending points to writable storage. The call fails for a closed or redirected input.
        if unsafe { GetNumberOfConsoleInputEvents(input, &mut pending) } == 0 {
            return None;
        }
        if pending == 0 {
            return Some(false);
        }
        let mut events = [INPUT_RECORD::default(); 32];
        let mut read = 0;
        // SAFETY: only web serve reads this input. There are already pending records.
        // Read no more than the allocated buffer or the pending count.
        if unsafe { ReadConsoleInputW(input, events.as_mut_ptr(), pending.min(events.len() as u32), &mut read) } == 0 {
            return None;
        }
        Some(events[..read as usize].iter().any(enter))
    }

    fn enter(record: &INPUT_RECORD) -> bool {
        if u32::from(record.EventType) != KEY_EVENT {
            return false;
        }
        // SAFETY: the event tag selects KeyEvent. ReadConsoleInputW sets its Unicode character.
        let key = unsafe { record.Event.KeyEvent };
        key.bKeyDown != 0 && unsafe { key.uChar.UnicodeChar } == u16::from(b'\r')
    }

    #[test]
    fn only_enter_key_down_counts_and_an_invalid_handle_does_not_wait() {
        use windows_sys::Win32::System::Console::{INPUT_RECORD_0, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0};

        let key = |down, ch| INPUT_RECORD {
            EventType: KEY_EVENT as u16,
            Event: INPUT_RECORD_0 { KeyEvent: KEY_EVENT_RECORD { bKeyDown: down, uChar: KEY_EVENT_RECORD_0 { UnicodeChar: ch }, ..Default::default() } },
        };
        assert!(enter(&key(1, u16::from(b'\r'))));
        assert!(!enter(&key(0, u16::from(b'\r'))));
        assert!(!enter(&key(1, u16::from(b'a'))));
        assert!(!enter(&INPUT_RECORD::default()));
        assert_eq!(pressed_enter(std::ptr::null_mut()), None);
    }
}

#[cfg(not(any(unix, windows)))]
fn pressed_enter() -> Option<bool> {
    None
}

fn browser_command(port: Option<u16>, run: &crate::platform::run::Run) -> Option<std::process::Command> {
    let port = port.filter(|_| !run.remote)?;
    crate::platform::browser::opener(&format!("http://127.0.0.1:{port}/"), run.display)
}

fn open(port: Option<u16>) {
    let Some(mut command) = browser_command(port, crate::platform::run::get()) else { return };
    let _ = std::thread::Builder::new().name("open web page".into()).spawn(move || {
        use std::process::Stdio;
        let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    });
}

#[cfg(windows)]
#[test]
fn local_browser_receives_only_the_address_and_ssh_does_not_open_it() {
    let local = crate::platform::run::Run { display: true, ..crate::platform::run::Run::unstated() };
    let remote = crate::platform::run::Run { remote: true, ..local.clone() };
    let command = browser_command(Some(48123), &local).unwrap();
    assert_eq!(command.get_args().collect::<Vec<_>>(), ["url.dll,FileProtocolHandler", "http://127.0.0.1:48123/"]);
    assert!(browser_command(Some(48123), &remote).is_none());
    assert!(browser_command(None, &local).is_none());
}

#[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
fn build(data: &Path, keep_serving: bool, [served, tried]: [Option<String>; 2], stopped: &dyn Fn() -> bool) -> Built {
    let revision = match super::web_package::revision(keep_serving, stopped) {
        Ok(Some(revision)) => revision,
        Ok(None) => return Built { tree: None, result: Ok(None) },
        Err(error) => return Built::error(error),
    };
    if tried.as_ref() == Some(&revision.tree) {
        return Built { tree: None, result: Ok(None) };
    }
    let result = if served.as_ref() == Some(&revision.tree) { Ok(None) } else { revision.load(data, stopped).map(Some) };
    Built { tree: Some(revision.tree), result }
}

#[cfg(not(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web"))))]
fn build(data: &Path, _: bool, _: [Option<String>; 2], stopped: &dyn Fn() -> bool) -> Built {
    Built { tree: None, result: load(data, stopped).map(Some) }
}

#[cfg(feature = "embedded-web")]
fn load(_: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Assets> {
    if stopped() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Web page load stopped."));
    }
    Assets::published()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", feature = "embedded-web")))]
fn load(_: &Path, _: &dyn Fn() -> bool) -> io::Result<Assets> {
    let text = "This build does not include a browser page. A Linux or macOS source build can build the page.";
    Err(Cause::NoPage(text).error(io::ErrorKind::Other, text))
}

#[cfg(test)]
pub(super) mod refresh_tests {
    use super::*;

    pub(in crate::app) fn assets(html: &str) -> Assets {
        use std::fmt::Write as _;
        let files = [("licenses.txt", b"License".as_slice()), ("live.html", html.as_bytes())];
        let mut manifest = String::new();
        for (name, bytes) in files {
            for byte in ring::digest::digest(&ring::digest::SHA256, bytes).as_ref() {
                write!(manifest, "{byte:02x}").unwrap();
            }
            writeln!(manifest, "  {name}").unwrap();
        }
        Assets::embedded(manifest.as_bytes(), &files).unwrap()
    }

    fn finish(link: &mut Link, tree: Option<&str>, result: io::Result<Option<Assets>>) -> bool {
        let (send, receive) = mpsc::sync_channel(1);
        send.send(Built { tree: tree.map(str::to_owned), result }).unwrap();
        link.worker = Some(Build { stop: Arc::new(AtomicBool::new(false)), result: receive, thread: std::thread::spawn(|| {}), automatic: true });
        link.finish_build(None, Path::new("/test")).unwrap()
    }

    #[test]
    fn refresh_keeps_the_server_and_pending_merge_after_a_failed_build() {
        let mut link = Link::new(false, None);
        link.server = Some(Server::start(assets("old"), Arc::new(link.inbox.clone()), None, Path::new("/test")).unwrap());
        let port = link.server.as_ref().unwrap().port().unwrap();
        link.served_tree = Some("first".into());
        link.main_merged(tempfile::tempdir().unwrap().path());
        assert!(!link.refresh_pending, "another group repository does not trigger a build");
        link.refresh_pending = true;
        assert!(finish(&mut link, Some("broken"), Err(io::Error::other("First line\nLong details"))));
        assert_eq!(link.served_tree.as_deref(), Some("first"));
        assert_eq!(link.tried_tree.as_deref(), Some("broken"));
        let warning = link.warning.as_deref().unwrap();
        assert!(warning.starts_with("Build failed. The current page still works."));
        assert!(!warning.contains("First line"));
        assert!(link.refresh_pending);
        assert!(!finish(&mut link, None, Ok(None)));
        assert!(link.warning.is_some());
        assert!(finish(&mut link, Some("fixed"), Ok(Some(assets("new")))));
        let server = link.server.as_ref().unwrap();
        assert_eq!(server.port().unwrap(), port);
        assert!(!server.pairing_code_pending());
        assert!(link.warning.is_none() && link.window.is_none());
        assert_eq!(link.served_tree.as_deref(), Some("fixed"));
    }

    /// A build of the first page, ended or not.
    fn first_build(result: Option<io::Result<Option<Assets>>>) -> (Build, mpsc::SyncSender<Built>) {
        let (send, receive) = mpsc::sync_channel(1);
        if let Some(result) = result {
            send.send(Built { tree: None, result }).unwrap();
        }
        (Build { stop: Arc::new(AtomicBool::new(false)), result: receive, thread: std::thread::spawn(|| {}), automatic: false }, send)
    }

    fn app(server: bool) -> App {
        let mut app = crate::app::tests::core_app();
        app.tern = true;
        let mut link = Link::new(false, None);
        link.recording = false;
        if server {
            link.server = Some(Server::start(assets("page"), Arc::new(link.inbox.clone()), None, Path::new("/test")).unwrap());
        }
        app.commands.web = Some(link);
        app
    }

    fn ask(app: &mut App, code: bool) -> Receiver<Result<String, String>> {
        let (answer, answered) = mpsc::channel();
        app.handle(Ev::Pairing(Ask { code, answer }));
        answered
    }

    fn update(app: &mut App) {
        let data = tempfile::tempdir().unwrap();
        link(app).update(data.path(), Path::new("/test"), None).unwrap();
        app.tell_code_given();
    }

    fn link(app: &mut App) -> &mut Link {
        app.commands.web.as_mut().unwrap()
    }

    fn json(answered: &Receiver<Result<String, String>>) -> serde_json::Value {
        serde_json::from_str(&answered.try_recv().unwrap().unwrap()).unwrap()
    }

    #[test]
    fn the_web_state_makes_no_code_and_starts_nothing() {
        let mut app = app(false);
        let state = ask(&mut app, false);
        assert_eq!(json(&state), serde_json::json!({ "web": true, "connected": false, "port": null }));
        update(&mut app);
        assert!(link(&mut app).worker.is_none() && !link(&mut app).listening());
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        link(&mut app).restart = Some(RestartState::holding(listener));
        assert_eq!(json(&ask(&mut app, false))["port"], port, "a restart keeps the port before its page is built");

        link(&mut app).recording = true;
        let state = json(&ask(&mut app, false));
        assert!(state["web"] == false && state["why"].as_str().unwrap().contains("recorded"));
        assert!(ask(&mut app, true).try_recv().unwrap().unwrap_err().contains("recorded"));
        app.commands.web = None;
        assert!(json(&ask(&mut app, false))["why"].as_str().unwrap().contains("collab web serve"));
        assert!(ask(&mut app, true).try_recv().unwrap().is_err());
        assert!(app.entries.is_empty());
    }

    #[test]
    fn a_code_goes_to_the_program_alone_and_the_person_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("collab.log");
        let log = crate::platform::log::Target::open(&file).unwrap();
        let _log = log.enter();
        crate::log!("a line");
        let mut app = app(true);
        link(&mut app).new_code().unwrap();
        let port = link(&mut app).server.as_ref().unwrap().port().unwrap();
        assert_eq!(json(&ask(&mut app, false)), serde_json::json!({ "web": true, "connected": false, "port": port }));
        assert!(matches!(link(&mut app).window, Some(Window::Invite { .. })), "the state leaves the person's code");

        let answered = ask(&mut app, true);
        let answer = json(&answered);
        let code = answer["code"].as_str().unwrap();
        assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
        let server = link(&mut app).server.as_ref().unwrap();
        assert_eq!(answer["port"], server.port().unwrap());
        assert!(server.pairing_code_pending());
        assert!(link(&mut app).window.is_none(), "the person's code no longer works");

        let [notice] = app.entries.as_slice() else { panic!("one notice") };
        assert!(notice.text.starts_with("At ") && notice.text.contains(CODE_GIVEN), "{}", notice.text);
        let mut kept = format!("{}{}{}", notice.text, notice.detail, std::fs::read_to_string(file).unwrap());
        assert!(kept.contains("a line"));
        // what the members read
        let mut messages = Vec::new();
        app.hub.read(|s| s.messages_before(i64::MAX, 100, &mut messages)).unwrap();
        messages.iter().for_each(|m| kept.push_str(&m.body));
        assert!(!kept.contains(code) && messages.iter().all(|m| !m.body.contains(CODE_GIVEN)));
    }

    #[test]
    fn a_first_page_built_for_a_program_shows_the_person_no_code() {
        let mut app = app(false);
        link(&mut app).worker = Some(first_build(Some(Ok(Some(assets("page"))))).0);
        let answered = ask(&mut app, true);
        update(&mut app);
        assert!(json(&answered)["code"].is_string());
        assert!(link(&mut app).listening() && link(&mut app).window.is_none());

        let mut app = self::app(false);
        link(&mut app).worker = Some(first_build(Some(Err(io::Error::other("no page")))).0);
        let answered = ask(&mut app, true);
        update(&mut app);
        assert_eq!(answered.try_recv().unwrap(), Err("no page".into()));
        assert!(link(&mut app).window.is_none() && app.entries.is_empty());
    }

    /// The nodes of the window in the local Tern view.
    fn drawn(app: &App) -> String {
        format!("{:?}", app.local_tern_view(None, Instant::now()))
    }

    #[test]
    fn a_failed_build_shows_fixed_words_and_a_new_try() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("collab.log");
        let log = crate::platform::log::Target::open(&file).unwrap();
        let _log = log.enter();
        let mut app = app(false);
        let output = "sh ended with exit status: 7. npm: output of the build";
        for (error, words) in
            [(Cause::Exit(7).error(io::ErrorKind::Other, output), "page build · exit 7"), (io::Error::other(output), "page build · unrecognized error")]
        {
            link(&mut app).worker = Some(first_build(Some(Err(error))).0);
            app.on_msg(tsp::Msg::OpenBrowser);
            assert!(matches!(link(&mut app).window, Some(Window::Building)));
            let error = link(&mut app).update(dir.path(), Path::new("/test"), None).unwrap_err();
            link(&mut app).failed(&error);
            let screen = drawn(&app);
            assert!(screen.contains("Collab could not prepare the page") && screen.contains(words) && screen.contains("Try again\""), "{screen}");
            assert!(!screen.contains("npm") && !screen.contains("exit status"), "{screen}");
            assert!(std::fs::read_to_string(&file).unwrap().contains(output));
        }

        // the button does what /web does
        let (worker, _build) = first_build(None);
        link(&mut app).worker = Some(worker);
        app.on_msg(tsp::Msg::OpenBrowser);
        assert!(link(&mut app).asked && matches!(link(&mut app).window, Some(Window::Building)));
        link(&mut app).cancel();

        link(&mut app).failed(&Cause::PortInUse(8080).error(io::ErrorKind::AddrInUse, "in use"));
        let screen = drawn(&app);
        assert!(screen.contains("Collab could not start the browser page") && screen.contains("Port 8080 is in use") && screen.contains("Try again\""));
        link(&mut app).failed(&Cause::Port(80).error(io::ErrorKind::PermissionDenied, "refused"));
        let screen = drawn(&app);
        assert!(screen.contains("Collab cannot use port 80.") && screen.contains("page server · port not available"), "{screen}");
        assert!(!screen.contains("Try again\"") && screen.contains("\"Close\""), "{screen}");
        for cause in [Cause::NoMatch, Cause::NoPage("Rebuild Collab from source.")] {
            link(&mut app).failed(&cause.error(io::ErrorKind::Other, "no page"));
            let screen = drawn(&app);
            assert!(screen.contains("Rebuild Collab from") && !screen.contains("Try again\"") && screen.contains("\"Close\""), "{screen}");
        }
    }

    #[test]
    fn the_window_gives_the_steps_in_order() {
        let mut app = app(false);
        let shown = |app: &mut App, forwarding: Option<&str>| {
            let window = Window::Invite { address: "http://127.0.0.1:1234/".into(), code: "123 456".into(), forwarding: forwarding.map(str::to_owned) };
            link(app).window = Some(window);
            drawn(app)
        };
        let order = |screen: &str, texts: &[&str]| {
            let at: Vec<_> = texts.iter().map(|text| screen.find(text).unwrap_or_else(|| panic!("{text}: {screen}"))).collect();
            assert!(at.is_sorted(), "{screen}");
        };
        let rest = ["http://127.0.0.1:1234/", "123 456", "It works once and expires in 2 minutes.", "New code", "\"Close\""];
        let screen = shown(&mut app, Some("ssh trial"));
        order(&screen, &[&["Open in browser", "On your own computer, run:", "ssh trial"][..], &rest].concat());
        let screen = shown(&mut app, None);
        order(&screen, &rest);
        assert!(!screen.contains("collab.web.step"), "one step has no number");
    }

    #[test]
    fn stop_ends_a_waiting_program_before_and_during_the_build() {
        for command in ["/stop", "/stop @all"] {
            // while a stopped build ends, before the program's own build starts
            let mut app = app(false);
            let (worker, _build) = first_build(Some(Ok(None)));
            worker.stop.store(true, Ordering::Relaxed);
            link(&mut app).worker = Some(worker);
            let answered = ask(&mut app, true);
            app.submit(command);
            assert_eq!(answered.try_recv(), Err(TryRecvError::Disconnected));
            update(&mut app);
            assert!(link(&mut app).worker.is_none());

            for person_waits in [false, true] {
                let (worker, _build) = first_build(None);
                let stopped = worker.stop.clone();
                link(&mut app).worker = Some(worker);
                link(&mut app).asked = person_waits;
                // from the browser, which cannot cancel the person's own request
                app.surface.browser = person_waits;
                let answered = ask(&mut app, true);
                update(&mut app);
                assert_eq!(answered.try_recv(), Err(TryRecvError::Empty));
                app.submit(command);
                assert_eq!(answered.try_recv(), Err(TryRecvError::Disconnected));
                assert_eq!(stopped.load(Ordering::Relaxed), !person_waits);
            }
        }
    }

    #[test]
    fn a_newer_program_takes_the_place_of_a_waiting_one() {
        let mut app = app(false);
        let (worker, build) = first_build(None);
        link(&mut app).worker = Some(worker);
        let first = ask(&mut app, true);
        let second = ask(&mut app, true);
        assert_eq!(first.try_recv(), Err(TryRecvError::Disconnected));
        build.send(Built { tree: None, result: Ok(Some(assets("page"))) }).unwrap();
        update(&mut app);
        assert!(json(&second)["code"].is_string());
        let (answer, _) = mpsc::channel();
        app.handle(Ev::Pairing(Ask { code: true, answer }));
        assert_eq!(app.entries.len(), 1, "a code that nobody took needs no notice");
    }

    /// A restart reads `--port` again but serves the inherited listener on
    /// that port: binding it again would fail as in use.
    #[test]
    fn a_restart_with_port_keeps_the_inherited_listener() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut link = Link::new(false, Some(RestartState::holding(listener)));
        link.port = Some(port);
        let (send, receive) = mpsc::sync_channel(1);
        send.send(Built { tree: None, result: Ok(Some(assets("page"))) }).unwrap();
        link.worker = Some(Build { stop: Arc::new(AtomicBool::new(false)), result: receive, thread: std::thread::spawn(|| {}), automatic: false });
        assert!(link.finish_build(None, Path::new("/test")).unwrap());
        assert_eq!(link.server.as_ref().unwrap().port().unwrap(), port);
    }
}

#[cfg(all(test, feature = "embedded-web"))]
mod tests {
    #[test]
    fn published_page_ignores_disk_and_can_stop_before_loading() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("web"), "Not a package directory").unwrap();
        assert!(super::load(data.path(), &|| false).is_ok());
        assert!(matches!(super::load(data.path(), &|| true), Err(e) if e.kind() == std::io::ErrorKind::Interrupted));
    }
}
