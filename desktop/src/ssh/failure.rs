use std::io;

use collab::text::plain;

/// The first collab with `collab web remote`.
const NEEDS: &str = "0.9.0";
const DETAIL: usize = 200;

/// Why there is no connection. `text` says it to the person.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
    #[cfg(windows)]
    NoClient,
    Unknown,
    ConnectionRefused,
    TimedOut,
    Unreachable,
    PermissionDenied,
    HostKeyChanged,
    NotTrusted,
    ForwardRefused,
    NotFound,
    TooOld,
    /// The host's collab speaks a newer protocol: its version.
    OtherVersion(String),
    NoGroup,
    PortTaken,
    /// The host's answer was not one of collab's.
    Answer,
    /// What the host's collab says.
    Refused(String),
    /// The same: another relay has the port in the container.
    PortInUse(String),
    Lost,
    /// The last line of ssh, or of `exec`.
    Ssh(String),
    Local(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Local(error.to_string())
    }
}

fn last_line(said: &str) -> String {
    said.lines().map(|line| plain(line, DETAIL)).rfind(|line| !line.is_empty()).unwrap_or_default()
}

impl Failure {
    /// What ssh's end means. ssh itself ends with 255, else with the exit
    /// code of the command on the host. Its texts are not translated.
    pub(super) fn of_ssh(exit: Option<i32>, said: &str, signed_in: bool) -> Self {
        if signed_in {
            return Self::Lost;
        }
        match exit {
            Some(super::NOT_FOUND) => return Self::NotFound,
            Some(255) | None => {}
            // An older collab does not know the command.
            Some(_) => return Self::TooOld,
        }
        let texts = [
            ("REMOTE HOST IDENTIFICATION HAS CHANGED", Self::HostKeyChanged),
            ("Host key verification failed", Self::NotTrusted),
            ("Permission denied (", Self::PermissionDenied),
            ("Too many authentication failures", Self::PermissionDenied),
            ("Could not resolve hostname", Self::Unknown),
            ("Connection refused", Self::ConnectionRefused),
            ("timed out", Self::TimedOut),
            ("No route to host", Self::Unreachable),
            ("Network is unreachable", Self::Unreachable),
        ];
        if let Some((_, failure)) = texts.into_iter().find(|(text, _)| said.contains(text)) {
            return failure;
        }
        Self::Ssh(last_line(said))
    }

    /// What the end of `exec` means. The container's own state says more.
    pub(super) fn of_exec(said: &str) -> Self {
        Self::Ssh(last_line(said))
    }

    /// A short text with the host's name, which marks code with backticks, and
    /// the text of ssh, the host or the system that follows it. None when the
    /// person cancelled.
    pub fn text(&self, host: &str) -> Option<(String, String)> {
        let detail = match self {
            Self::Refused(text) | Self::PortInUse(text) | Self::Ssh(text) | Self::Local(text) => text.clone(),
            _ => String::new(),
        };
        let text = match self {
            Self::Cancelled => return None,
            #[cfg(windows)]
            Self::NoClient => {
                "Windows has no OpenSSH client. Open the Windows settings, search for \"optional features\", add \"OpenSSH Client\", then try again.".into()
            }
            Self::Unknown => format!("No host named {host} was found. Check the name."),
            Self::ConnectionRefused => format!("{host} refused the connection. Check that its SSH server runs and that the port is right."),
            Self::TimedOut => format!("{host} did not answer in time. Check your network, then try again."),
            Self::Unreachable => format!("Your network has no route to {host}. Check your network, then try again."),
            Self::PermissionDenied => format!("{host} did not accept the sign-in. Check the user name, the password or the key, then try again."),
            Self::HostKeyChanged => format!(
                "The host key of {host} is not the one that ssh remembers. Someone may be reading the connection, or the host was installed again. \
                 Ask its administrator. If the change is right, connect once with `ssh` in a terminal: it says how to replace the key."
            ),
            Self::NotTrusted => format!("Collab did not connect, because the host key of {host} is not trusted."),
            Self::ForwardRefused => format!(
                "The SSH server of {host} does not allow the forward that Collab needs. Its administrator can check `AllowTcpForwarding`, \
                 `AllowStreamLocalForwarding`, `DisableForwarding`, `PermitOpen` and the limits of your key in `authorized_keys`."
            ),
            Self::NotFound => format!("Collab was not found on {host}. Install Collab {NEEDS} or later there, then try again."),
            Self::TooOld => format!("Collab on {host} is too old. Collab {NEEDS} or later is needed. Run `collab update` there, then try again."),
            Self::OtherVersion(version) => format!("{host} has Collab {version}, which is newer than this app can use. Update this app, then try again."),
            Self::NoGroup => format!("No group runs on {host}. Start one there with `collab web serve DIR`, then try again."),
            Self::PortTaken => "Another program took each local port that Collab picked. Try again.".into(),
            Self::Answer => format!("Collab could not read the answer of {host}. Try again."),
            Self::Refused(_) | Self::PortInUse(_) => format!("Collab on {host} could not do this: "),
            Self::Lost => format!("The connection to {host} ended."),
            Self::Ssh(text) if text.is_empty() => format!("`ssh` could not connect to {host}."),
            Self::Ssh(_) => format!("`ssh` could not connect to {host}: "),
            Self::Local(_) => "Collab could not start the connection: ".into(),
        };
        Some((text, detail))
    }
}
