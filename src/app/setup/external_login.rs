//! Run a provider's sign-in or installer in a cancellable process group.

use std::io;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::{capture, command_shell, proc, run};

#[derive(Clone, Copy)]
pub(crate) enum LoginSite {
    Terminal,
    Tern,
    Web,
    Desktop,
}

impl LoginSite {
    pub(super) fn allowed(self, display: bool, remote: bool, recording: bool) -> bool {
        display && !remote && !recording && matches!(self, Self::Terminal | Self::Desktop)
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
        #[cfg(test)]
        if let Some(command) = self.command {
            return SetupProcess::start(command(operation), self);
        }
        let mut cmd = operation.command();
        // Setup precedes repository trust. Run outside the project.
        let home = crate::platform::paths::user_home()
            .filter(|home| home.is_absolute())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No absolute home directory"))?;
        cmd.current_dir(home);
        SetupProcess::start(cmd, self)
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
    fn command(self) -> Command {
        match self {
            Self::SignIn(tool) => tool.command(),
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

    fn command(self) -> Command {
        match self {
            Self::Claude => {
                let mut cmd = Command::new(crate::platform::paths::claude());
                cmd.args(["auth", "login"]);
                cmd
            }
            Self::Agy => {
                let mut cmd = Command::new(crate::harness::antigravity::PROGRAM);
                cmd.arg("login");
                cmd
            }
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

pub(crate) struct SetupProcess {
    child: Option<Child>,
    stdout: Option<capture::Capture>,
    pub(crate) link: Option<String>,
}

impl SetupProcess {
    pub(super) fn start(mut cmd: Command, access: &LoginAccess<'_>) -> io::Result<Self> {
        access.check_stop()?;
        let (read, write) = io::pipe()?;
        let child = proc::spawn_hidden(cmd.stdin(Stdio::null()).stdout(write.try_clone()?).stderr(write))?;
        drop(cmd);
        let mut process = Self { child: Some(child), stdout: None, link: None };
        process.stdout = Some(capture::Capture::start(read, 32 * 1024)?);
        Ok(process)
    }

    pub(super) fn poll(&mut self, operation: Operation) -> io::Result<(bool, Option<bool>)> {
        let mut changed = false;
        if let Operation::SignIn(tool) = operation
            && self.link.is_none()
            && let Some(capture) = &self.stdout
            && let capture::Sink::Memory { kept, .. } = &*capture::lock(&capture.sink())
            && let Some(link) = tool.link(kept)
        {
            self.link = Some(link.to_owned());
            changed = true;
        }
        Ok((changed, self.child.as_mut().map(Child::try_wait).transpose()?.flatten().map(|status| status.success())))
    }

    fn end(&mut self) -> io::Result<capture::Output> {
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
        let command = Operation::Install.command();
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
        for site in [LoginSite::Terminal, LoginSite::Desktop, LoginSite::Tern, LoginSite::Web] {
            assert_eq!(site.allowed(true, false, false), matches!(site, LoginSite::Terminal | LoginSite::Desktop));
            assert!(!site.allowed(false, false, false));
            assert!(!site.allowed(true, true, false));
            assert!(!site.allowed(true, false, true));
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
