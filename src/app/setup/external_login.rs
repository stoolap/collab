//! Run a provider's sign-in or installer in a cancellable process group.

use std::io::{self, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
use crate::app::prompt::typed;
use crate::app::signin::Action;
use crate::harness::sign_in::unwrapped;
use crate::platform::{browser, capture, command_shell, proc, run};

#[derive(Clone, Copy, Debug)]
pub(crate) enum LoginSite {
    Terminal,
    Tern,
    Web,
    Desktop,
}

impl LoginSite {
    pub(super) fn allowed(self, display: bool, remote: bool, recording: bool) -> bool {
        match self {
            Self::Terminal | Self::Desktop => display && !remote && !recording,
            // The person's browser is elsewhere: the host needs no display.
            Self::Web => !recording,
            Self::Tern => false,
        }
    }

    /// Whether the page can carry a tool's sign-in: the tool prints its link,
    /// opens nothing on the host and reads the code from its input.
    pub(super) fn signs_in(self) -> bool {
        !matches!(self, Self::Web) || browser::STAYS_CLOSED
    }
}

pub(crate) struct LoginAccess<'a> {
    pub(super) site: LoginSite,
    pub(super) allowed: bool,
    pub(super) stop: Option<&'a AtomicBool>,
    #[cfg(test)]
    pub(super) command: Option<&'a dyn Fn(Operation) -> Command>,
}

impl<'a> LoginAccess<'a> {
    pub(crate) fn new(site: LoginSite, stop: Option<&'a AtomicBool>) -> Self {
        let run = run::get();
        Self {
            site,
            allowed: site.allowed(run.display, run.remote, run.recording),
            stop,
            #[cfg(test)]
            command: None,
        }
    }

    pub(super) fn check_stop(&self) -> io::Result<()> {
        if self.stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        Ok(())
    }

    pub(super) fn start(&self, operation: Operation) -> io::Result<SetupProcess> {
        let page = matches!(self.site, LoginSite::Web);
        let asks_code = page && matches!(operation, Operation::SignIn(_));
        #[cfg(test)]
        if let Some(command) = self.command {
            let mut cmd = command(operation);
            if page {
                browser::keep_closed(&mut cmd);
            }
            return SetupProcess::start(cmd, self, asks_code);
        }
        let mut cmd = operation.command(page);
        if page {
            browser::keep_closed(&mut cmd);
        }
        // Setup precedes repository trust. Run outside the project.
        let home = crate::platform::paths::user_home()
            .filter(|home| home.is_absolute())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No absolute home directory"))?;
        cmd.current_dir(home);
        SetupProcess::start(cmd, self, asks_code)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Tool {
    Claude,
    Agy,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    SignIn(Tool),
    Install,
}

impl Operation {
    /// `page`: a Web page asks, so the tool must not count on a browser here.
    fn command(self, page: bool) -> Command {
        match self {
            Self::SignIn(tool) => tool.command(page),
            Self::Install => command_shell::claude_installer(),
        }
    }
}

impl Tool {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Agy => "Antigravity",
        }
    }

    pub(crate) fn help(self) -> &'static str {
        match self {
            Self::Claude => "Run claude auth login in another terminal.",
            Self::Agy => "Run agy login in another terminal.",
        }
    }

    fn command(self, page: bool) -> Command {
        match self {
            Self::Claude => {
                let mut cmd = Command::new(crate::platform::paths::claude());
                cmd.args(["auth", "login"]);
                cmd
            }
            Self::Agy => {
                let mut cmd = Command::new(crate::harness::antigravity::PROGRAM);
                cmd.arg("login").args(page.then_some("--no-browser"));
                cmd
            }
        }
    }

    /// What the tool says when it refuses a code and waits for another. It
    /// ends after any other failure, as Antigravity does after each one.
    fn refusal(self) -> Option<&'static [u8]> {
        match self {
            Self::Claude => Some(b"That doesn't look like the full code"),
            Self::Agy => None,
        }
    }

    fn link(self, bytes: &[u8]) -> Option<&str> {
        let prefix = match self {
            Self::Claude => "https://claude.ai/oauth/authorize?",
            Self::Agy => "https://accounts.google.com/o/oauth2/auth?",
        };
        // A complete line only. Do not show partial links or other output.
        bytes.split_inclusive(|&b| b == b'\n').find_map(|line| {
            let line = std::str::from_utf8(line.strip_suffix(b"\n")?).ok()?.trim();
            let query = line.strip_prefix(prefix)?;
            (!query.is_empty() && line.len() <= 4096 && query.bytes().all(|b| b.is_ascii_graphic())).then_some(line)
        })
    }
}

pub(crate) const FALLBACK: &str = "If the browser did not open, open this link in a browser on this computer:";

/// How long a tool can take to print its link for the page.
const LINK_WAIT: Duration = Duration::from_secs(30);
/// Longer than a tool's code, or the whole address that holds one.
const MAX_CODE: usize = 4096;

/// The code that the person brings from the browser. It goes to the tool's
/// input only: never to its arguments, its environment, a log or the screen.
pub(crate) struct Code {
    stdin: ChildStdin,
    input: String,
    /// The tool has a code, and had printed this much before it.
    sent: Option<usize>,
    pub(super) refused: bool,
    until: Instant,
}

impl Code {
    pub(super) fn sent(&self) -> bool {
        self.sent.is_some()
    }

    pub(super) fn shown(&self) -> Option<(String, String)> {
        crate::app::signin::masked(&self.input)
    }

    pub(super) fn can_submit(&self) -> bool {
        !self.input.is_empty() && !self.sent()
    }

    /// One line with no control character, up to `MAX_CODE`.
    fn insert(&mut self, text: &str) {
        if self.sent() {
            return;
        }
        for c in unwrapped(text).chars().filter(|c| !c.is_control()) {
            if self.input.len() + c.len_utf8() > MAX_CODE {
                break;
            }
            self.input.push(c);
        }
        self.refused = false;
    }
}

pub(crate) struct SetupProcess {
    child: Option<Child>,
    stdout: Option<capture::Capture>,
    pub(crate) link: Option<String>,
    /// Only for a page's sign-in.
    pub(super) code: Option<Code>,
}

impl SetupProcess {
    pub(super) fn start(mut cmd: Command, access: &LoginAccess<'_>, asks_code: bool) -> io::Result<Self> {
        access.check_stop()?;
        let (read, write) = io::pipe()?;
        let stdin = if asks_code { Stdio::piped() } else { Stdio::null() };
        let mut child = proc::spawn_hidden(cmd.stdin(stdin).stdout(write.try_clone()?).stderr(write))?;
        drop(cmd);
        let code = child.stdin.take().map(|stdin| Code { stdin, input: String::new(), sent: None, refused: false, until: Instant::now() + LINK_WAIT });
        let mut process = Self { child: Some(child), stdout: None, link: None, code };
        process.stdout = Some(capture::Capture::start(read, 32 * 1024)?);
        Ok(process)
    }

    pub(super) fn poll(&mut self, operation: Operation) -> io::Result<(bool, Option<bool>)> {
        let mut changed = false;
        if let Operation::SignIn(tool) = operation
            && let Some(capture) = &self.stdout
            && let capture::Sink::Memory { kept, .. } = &*capture::lock(&capture.sink())
        {
            if self.link.is_none()
                && let Some(link) = tool.link(kept)
            {
                self.link = Some(link.to_owned());
                changed = true;
            }
            if let Some(code) = &mut self.code
                && let Some(at) = code.sent
                && let Some(refusal) = tool.refusal()
                && kept.get(at..).is_some_and(|new| new.windows(refusal.len()).any(|part| part == refusal))
            {
                (code.sent, code.refused) = (None, true);
                changed = true;
            }
        }
        let ended = self.child.as_mut().map(Child::try_wait).transpose()?.flatten().map(|status| status.success());
        let no_link = self.link.is_none() && self.code.as_ref().is_some_and(|code| Instant::now() >= code.until);
        Ok((changed, ended.or(no_link.then_some(false))))
    }

    /// The field that takes the code: once the link is known, it has the keys.
    pub(super) fn field(&self) -> Option<&Code> {
        self.code.as_ref().filter(|_| self.link.is_some())
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Action> {
        let code = self.code.as_mut()?;
        match key.code {
            KeyCode::Esc => return Some(Action::Cancel),
            KeyCode::Enter => return Some(Action::Submit),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Some(Action::Copy),
            KeyCode::Backspace if !code.sent() => drop(code.input.pop()),
            KeyCode::Char(c) if typed(key.modifiers) => code.insert(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
        None
    }

    pub(super) fn paste(&mut self, text: &str) {
        if let Some(code) = &mut self.code {
            code.insert(text);
        }
    }

    pub(super) fn says_stop(&self) -> bool {
        self.code.as_ref().is_some_and(|code| code.input.trim() == "/stop")
    }

    /// Gives the tool the code. It read the one before, so this fits the
    /// pipe and does not wait. A tool that ended shows in `poll`.
    pub(super) fn submit(&mut self) {
        let (Some(code), Some(capture)) = (&mut self.code, &self.stdout) else { return };
        if !code.can_submit() {
            return;
        }
        let printed = if let capture::Sink::Memory { kept, .. } = &*capture::lock(&capture.sink()) { kept.len() } else { 0 };
        (code.sent, code.refused) = (Some(printed), false);
        let line = std::mem::take(&mut code.input) + "\n";
        let _ = code.stdin.write_all(line.as_bytes()).and_then(|()| code.stdin.flush());
    }

    /// Why a page's sign-in ended, in collab's words: the tool's own can
    /// repeat the code. Empty when the tool's command says enough.
    pub(super) fn sign_in_error(&self, tool: Tool) -> String {
        let Some(code) = &self.code else { return String::new() };
        let (name, help) = (tool.name(), tool.help());
        if self.link.is_none() {
            format!("{name} gave no sign-in link. {help}")
        } else if code.sent() {
            format!("{name} could not sign in with this code. Go back to start a new sign-in, or {}", help.replacen("Run", "run", 1))
        } else {
            String::new()
        }
    }

    fn end(&mut self) -> io::Result<capture::Output> {
        self.code = None;
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            let _ = proc::kill_group(pid);
            let _ = child.wait();
            proc::ended(pid);
        }
        self.stdout.take().map_or_else(|| Ok(capture::Output::default()), capture::Capture::finish)
    }

    pub(super) fn install_error(&mut self) -> String {
        let Ok(out) = self.end() else { return String::new() };
        if out.more != 0 || out.cut {
            return String::new();
        }
        let last_line = String::from_utf8_lossy(&out.kept)
            .lines()
            .rev()
            .map(|line| line.trim().chars().filter(|c| !c.is_control()).collect::<String>())
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        if let Some((at, _)) = last_line.char_indices().nth(180) { format!("{}…", &last_line[..at]) } else { last_line }
    }
}

impl Drop for SetupProcess {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_passes_the_displayed_command_to_its_shell() {
        let command = Operation::Install.command(false);
        let displayed = command_shell::CLAUDE_INSTALL_COMMAND;
        assert_eq!(command.get_args().last(), Some(std::ffi::OsStr::new(displayed)));
        assert_eq!(displayed.matches("https://claude.ai/install.").count(), 1);
        let mut curl_args = displayed.split_whitespace().skip_while(|word| !matches!(*word, "curl" | "curl.exe")).skip(1);
        assert_eq!(curl_args.next(), Some("-q"));
        let words: Vec<_> = curl_args.collect();
        for option in ["--proto", "--proto-redir"] {
            assert!(words.windows(2).any(|args| args[0] == option && args[1].trim_matches('\'') == "=https"));
        }
    }

    #[test]
    fn only_a_local_desktop_or_terminal_offers_to_start_the_browser() {
        for site in [LoginSite::Terminal, LoginSite::Desktop, LoginSite::Tern] {
            assert_eq!(site.allowed(true, false, false), matches!(site, LoginSite::Terminal | LoginSite::Desktop));
            assert!(!site.allowed(false, false, false));
            assert!(!site.allowed(true, true, false));
            assert!(!site.allowed(true, false, true));
        }
    }

    /// The host of a page can be reached over SSH and have no display. A
    /// recording would keep the typed code.
    #[test]
    fn a_page_needs_no_display_on_the_host_but_no_recording() {
        for (display, remote) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(LoginSite::Web.allowed(display, remote, false));
            assert!(!LoginSite::Web.allowed(display, remote, true));
        }
    }

    #[test]
    fn a_page_asks_the_tools_to_open_nothing_here() {
        let args = |tool: Tool, page| tool.command(page).get_args().map(|arg| arg.to_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(args(Tool::Agy, true), ["login", "--no-browser"]);
        assert_eq!(args(Tool::Agy, false), ["login"]);
        assert_eq!(args(Tool::Claude, true), args(Tool::Claude, false));
        for operation in [Operation::SignIn(Tool::Claude), Operation::SignIn(Tool::Agy), Operation::Install] {
            let mut cmd = operation.command(true);
            browser::keep_closed(&mut cmd);
            let env = |name: &str| cmd.get_envs().find(|(key, _)| *key == name).map(|(_, value)| value.and_then(|v| v.to_str()));
            assert_eq!((env("BROWSER"), env("DISPLAY"), env("WAYLAND_DISPLAY")), (Some(Some("true")), Some(None), Some(None)));
        }
    }

    #[test]
    fn accepts_only_complete_links_from_the_tools_observed_hosts() {
        let claude = "https://claude.ai/oauth/authorize?state=fake";
        let agy = "https://accounts.google.com/o/oauth2/auth?state=fake";
        for (tool, link) in [(Tool::Claude, claude), (Tool::Agy, agy)] {
            assert_eq!(tool.link(format!("someone@example.invalid\n  {link}\r\n").as_bytes()), Some(link));
            assert_eq!(tool.link(link.as_bytes()), None);
            for bad in [link.replace("https://", "http://"), link.replace(".com/", ".com.invalid/").replace(".ai/", ".ai.invalid/"), format!("{link}\x1b")] {
                assert!(tool.link(format!("{bad}\n").as_bytes()).is_none());
            }
        }
        assert!(Tool::Claude.link(format!("{agy}\n").as_bytes()).is_none());
    }
}
