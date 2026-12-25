//! Why Collab could not prepare or serve the page, in fixed words.

use std::borrow::Cow;
use std::{fmt, io};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    /// A command of the build ended with this code.
    Exit(i32),
    TimedOut,
    Stopped,
    /// The source has no page for this binary.
    NoMatch,
    /// This binary has no page: the text says where to get one.
    NoPage(&'static str),
    PortInUse(u16),
    /// The system refused the port for another reason.
    Port(u16),
    Unknown,
}

impl Cause {
    pub fn title(self) -> &'static str {
        match self {
            Self::PortInUse(_) | Self::Port(_) => "Collab could not start the browser page",
            _ => "Collab could not prepare the page",
        }
    }

    /// What the person can do.
    pub fn next(self) -> Cow<'static, str> {
        match self {
            Self::NoMatch => "Rebuild Collab from main and restart it.".into(),
            Self::NoPage(next) => next.into(),
            Self::PortInUse(port) => format!("Port {port} is in use. Choose another port with --port.").into(),
            Self::Port(port) => format!("Collab cannot use port {port}. Choose another port with --port.").into(),
            Self::Exit(_) | Self::TimedOut | Self::Stopped | Self::Unknown => "Try again. If this happens again, install Collab again.".into(),
        }
    }

    /// The small technical line.
    pub fn detail(self) -> Cow<'static, str> {
        match self {
            Self::Exit(code) => format!("page build · exit {code}").into(),
            Self::TimedOut => "page build · timed out".into(),
            Self::Stopped => "page build · stopped".into(),
            Self::NoMatch => "page build · no matching package".into(),
            Self::NoPage(_) => "page build · not in this build".into(),
            Self::PortInUse(_) => "page server · port in use".into(),
            Self::Port(_) => "page server · port not available".into(),
            Self::Unknown => "page build · unrecognized error".into(),
        }
    }

    /// A new try can clear it.
    pub fn again(self) -> bool {
        !matches!(self, Self::NoMatch | Self::NoPage(_) | Self::Port(_))
    }

    /// An error that keeps the cause. `message` can hold a program's output.
    pub fn error(self, kind: io::ErrorKind, message: impl Into<String>) -> io::Error {
        io::Error::new(kind, Failure { cause: self, message: message.into() })
    }

    pub fn of(error: &io::Error) -> Self {
        match error.get_ref().and_then(|inner| inner.downcast_ref::<Failure>()) {
            Some(failure) => failure.cause,
            None if error.kind() == io::ErrorKind::Interrupted => Self::TimedOut,
            None => Self::Unknown,
        }
    }
}

#[derive(Debug)]
struct Failure {
    cause: Cause,
    message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

#[test]
fn an_error_outside_the_list_shows_none_of_its_text() {
    let raw = io::Error::other("npm: /home/ada/secret-path failed");
    let cause = Cause::of(&raw);
    assert_eq!((cause, &*cause.detail(), cause.again()), (Cause::Unknown, "page build · unrecognized error", true));
    assert_eq!(Cause::of(&io::ErrorKind::Interrupted.into()), Cause::TimedOut);
    let known = Cause::Exit(3).error(io::ErrorKind::Other, "sh ended. npm: secret-path");
    assert_eq!((Cause::of(&known), known.to_string().as_str()), (Cause::Exit(3), "sh ended. npm: secret-path"));
    for cause in [cause, Cause::of(&known)] {
        assert!(!format!("{} {} {}", cause.title(), cause.next(), cause.detail()).contains("secret-path"));
    }
}
