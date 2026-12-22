//! Local controls for the shared browser screen. The transcript never owns an invite.

use super::*;
use crate::web::{AllowedOrigin, Assets, RestartGuard, RestartState, Server};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;

pub(super) const PLAIN: &str =
    "To use a browser, close this session with /quit. Then run collab web serve in this directory. Your conversation continues there.";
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
            link.notice(Window::Note(error.to_string()));
        }
    }

    pub(super) fn renew_browser_code(&mut self) {
        if let Some(link) = &mut self.commands.web
            && let Err(error) = link.new_code()
        {
            link.notice(Window::Note(error.to_string()));
        }
    }
}

impl Link {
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
            refresh_pending: false,
            served_tree: None,
            tried_tree: None,
            warning: None,
            window: None,
            recording,
            interrupt,
            stdin_closed: false,
        }
    }

    pub(super) fn should_poll(&self) -> bool {
        self.interrupt.is_some() || matches!(self.window, Some(Window::Invite { .. }))
    }

    pub(super) fn interrupted(&self) -> bool {
        self.interrupt.as_ref().is_some_and(|interrupt| interrupt.flag().load(Ordering::Relaxed))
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
            let _ = send.send(build(&data, keep_serving, skip, &|| signal.load(Ordering::Relaxed)));
            if let Some(wake) = wake {
                let _ = wake.send(Ev::Redraw);
            }
        })?;
        self.worker = Some(Build { stop, result, thread, automatic });
        Ok(())
    }

    pub(super) fn cancel(&mut self) {
        if let Some(worker) = &self.worker
            && !worker.automatic
        {
            worker.stop.store(true, Ordering::Relaxed);
        }
        self.window = None;
    }

    pub(super) fn new_code(&mut self) -> io::Result<()> {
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
        let updated = self.finish_build(Some(data), root);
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

    fn finish_build(&mut self, data: Option<&Path>, root: &Path) -> io::Result<bool> {
        if let Some(worker) = &self.worker {
            let result = match worker.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Built::error(io::Error::other("The web page builder stopped."))),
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

    pub(super) fn notice(&mut self, window: Window) {
        if self.interrupt.is_some() {
            match window {
                Window::Building => println!("Building the web page…"),
                Window::Note(note) => println!("{note}"),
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
    Err(io::Error::other("This build does not include a browser page. A Linux or macOS source build can build the page."))
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    fn assets(html: &str) -> Assets {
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
