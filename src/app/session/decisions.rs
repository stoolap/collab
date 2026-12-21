use std::{
    fmt, io,
    sync::atomic::{AtomicBool, Ordering},
};

use super::{Paths, TerminalDriver, nocommit, setup, trust, tsp};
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
    Values { decisions: Decisions<'a>, stop: &'a AtomicBool },
}

impl Input<'_> {
    pub(super) fn terminal(&self) -> Option<&'static TerminalDriver> {
        match self {
            Self::Screen(terminal) => Some(terminal),
            Self::Values { .. } => None,
        }
    }

    pub(super) fn setup(&mut self, paths: &Paths, requested: bool, session: Option<&mut Session<tsp::Msg>>) -> io::Result<SetupDecision> {
        self.check_stop()?;
        if !setup::needed(paths, requested) {
            return Ok(SetupDecision::Claude);
        }
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => setup::run_tern(session),
                None => (terminal.setup)(),
            },
            Self::Values { decisions, .. } => decisions.setup.take().ok_or_else(|| NeedsDecision::Setup.error()),
        }
    }

    pub(super) fn first_commit(&self, paths: &Paths, session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        match self {
            Self::Screen(terminal) => match nocommit::needed(paths) {
                Some(missing) => match session {
                    Some(session) => nocommit::tern(paths, missing, session),
                    None => (terminal.first_commit)(paths, missing),
                },
                None => Ok(true),
            },
            Self::Values { decisions, stop } => {
                let Some(missing) = nocommit::needed_stoppable(paths, stop)? else { return Ok(true) };
                let choice = decisions.first_commit.ok_or_else(|| NeedsDecision::FirstCommit(missing).error())?;
                nocommit::apply(paths, missing, choice, stop)
            }
        }
    }

    pub(super) fn trust(&self, paths: &Paths, session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        self.check_stop()?;
        let review = TrustReview::needed(paths);
        self.check_stop()?;
        let Some(review) = review else { return Ok(true) };
        match self {
            Self::Screen(terminal) => match session {
                Some(session) => trust::tern(paths, review, session),
                None => (terminal.trust)(paths, review),
            },
            Self::Values { decisions, .. } => match decisions.trust {
                Some(TrustDecision::Trust(approved)) if !review.matches(approved) => Err(NeedsDecision::Trust(Box::new(review)).error()),
                Some(choice) => trust::apply(paths, choice),
                None => Err(NeedsDecision::Trust(Box::new(review)).error()),
            },
        }
    }

    pub(super) fn check_stop(&self) -> io::Result<()> {
        if matches!(self, Self::Values { stop, .. } if stop.load(Ordering::Relaxed)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
