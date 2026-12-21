use std::{
    fmt, io,
    sync::atomic::{AtomicBool, Ordering},
};

use super::{Paths, TerminalDriver, WebScreenInbox, nocommit, setup, trust, tsp, tsp::StartScreen};
use tern_sdk::Session;

pub use nocommit::Decision as FirstCommitDecision;
pub use nocommit::Missing as FirstCommitMissing;
pub use setup::Start as SetupDecision;
pub use trust::{Decision as TrustDecision, Review as TrustReview, Row as TrustRow, What as TrustItem};

#[derive(Debug, Default)]
pub struct Decisions<'a> {
    pub setup: Option<SetupDecision>,
    pub first_commit: Option<FirstCommitDecision>,
    pub trust: Option<TrustDecision<'a>>,
}

/// The next decision the caller must supply. An earlier choice may change it.
#[derive(Debug)]
pub enum NeedsDecision {
    Setup,
    FirstCommit(nocommit::Missing),
    Trust(Box<TrustReview>),
}

impl NeedsDecision {
    fn error(self) -> io::Error {
        io::Error::other(self)
    }
}

impl fmt::Display for NeedsDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Setup => "Choose a provider before starting Collab.",
            Self::FirstCommit(_) => "Choose how to work without a first commit.",
            Self::Trust(_) => "Review repository trust before starting Collab.",
        })
    }
}

impl std::error::Error for NeedsDecision {}

pub(super) enum Input<'a> {
    Screen(&'static TerminalDriver),
    Values {
        decisions: Decisions<'a>,
        stop: &'a AtomicBool,
    },
    /// The attached page asks the person.
    Page {
        inbox: &'a WebScreenInbox,
        stop: &'a AtomicBool,
        pending: Option<&'a dyn Fn() -> io::Result<()>>,
    },
}

impl Input<'_> {
    pub(super) fn terminal(&self) -> Option<&'static TerminalDriver> {
        match self {
            Self::Screen(terminal) => Some(terminal),
            Self::Values { .. } | Self::Page { .. } => None,
        }
    }

    fn stop(&self) -> Option<&AtomicBool> {
        match self {
            Self::Values { stop, .. } | Self::Page { stop, .. } => Some(stop),
            Self::Screen(_) => None,
        }
    }

    pub(super) fn setup(&mut self, paths: &Paths, requested: bool, session: Option<&mut Session<tsp::Msg>>) -> io::Result<SetupDecision> {
        self.check_stop()?;
        if !setup::needed(paths, requested) {
            return Ok(SetupDecision::Claude);
        }
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => setup::run(StartScreen::tern(session, setup::TITLE), setup::LoginSite::Tern),
                None => (terminal.setup)(),
            },
            Self::Values { decisions, .. } => decisions.setup.take().ok_or_else(|| NeedsDecision::Setup.error()),
            Self::Page { inbox, stop, pending } => {
                pending.map_or(Ok(()), |notify| notify())?;
                let site = if pending.is_some() { setup::LoginSite::Desktop } else { setup::LoginSite::Web };
                setup::run(StartScreen::page(inbox, stop, setup::TITLE, "start.setup").with_project(&paths.root), site)
            }
        }
    }

    pub(super) fn first_commit(&self, paths: &Paths, mut session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        use nocommit::{CommitMode, Missing, Next};
        let missing = match self.stop() {
            Some(stop) => nocommit::needed_stoppable(paths, stop)?,
            None => {
                let interrupt = crate::platform::proc::Interrupt::catch();
                nocommit::needed_stoppable(paths, interrupt.flag())?
            }
        };
        if let Self::Values { decisions, stop } = self {
            // The outgoing desktop shell does not own these screens.
            let Some(missing @ (Missing::Commit | Missing::Repository)) = missing else { return Ok(true) };
            let choice = decisions.first_commit.ok_or_else(|| NeedsDecision::FirstCommit(missing).error())?;
            return nocommit::apply(paths, missing, choice, stop);
        }
        let next = match missing {
            Some(missing) => self.commit_screen(paths, missing, CommitMode::Ask, session.as_deref_mut())?,
            None => Next::Go,
        };
        match next {
            Next::Exit => Ok(false),
            Next::Go => self.git_identity(paths, false, session),
            Next::VerifyIdentity(missing) => {
                if !self.git_identity(paths, true, session.as_deref_mut())? {
                    return Ok(false);
                }
                Ok(self.commit_screen(paths, missing, CommitMode::Create, session)? == Next::Go)
            }
        }
    }

    fn commit_screen(
        &self,
        paths: &Paths,
        missing: FirstCommitMissing,
        mode: nocommit::CommitMode,
        session: Option<&mut Session<tsp::Msg>>,
    ) -> io::Result<nocommit::Next> {
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => nocommit::show(paths, missing, mode, StartScreen::tern(session, "collab")),
                None => (terminal.first_commit)(paths, missing, mode),
            },
            Self::Values { .. } => Ok(nocommit::Next::Go),
            Self::Page { inbox, stop, pending } => {
                pending.map_or(Ok(()), |notify| notify())?;
                nocommit::show(paths, missing, mode, StartScreen::page(inbox, stop, "collab", "start.first-commit"))
            }
        }
    }

    fn git_identity(&self, paths: &Paths, create: bool, session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        use nocommit::identity;
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => identity::show(paths, create, StartScreen::tern(session, "collab"), None),
                None => (terminal.git_identity)(paths, create),
            },
            Self::Values { .. } => Ok(true),
            Self::Page { inbox, stop, pending } => identity::show(paths, create, StartScreen::page(inbox, stop, "collab", "start.git-identity"), *pending),
        }
    }

    pub(super) fn trust(&self, paths: &Paths, session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        self.check_stop()?;
        let review = TrustReview::needed_stoppable(paths, &|| self.check_stop())?;
        self.check_stop()?;
        let Some(review) = review else { return Ok(true) };
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => trust::show(paths, review, StartScreen::tern(session, "collab")),
                None => (terminal.trust)(paths, review),
            },
            Self::Values { decisions, .. } => match decisions.trust {
                Some(TrustDecision::Trust(approved)) if !review.matches(approved) => Err(NeedsDecision::Trust(Box::new(review)).error()),
                Some(choice) => trust::apply(paths, choice),
                None => Err(NeedsDecision::Trust(Box::new(review)).error()),
            },
            Self::Page { inbox, stop, pending } => {
                pending.map_or(Ok(()), |notify| notify())?;
                trust::show(paths, review, StartScreen::page(inbox, stop, "collab", "start.trust").with_project(&paths.root))
            }
        }
    }

    pub(super) fn check_stop(&self) -> io::Result<()> {
        if self.stop().is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
