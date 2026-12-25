use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};

use super::{Paths, TerminalDriver, WebScreenInbox, nocommit, setup, trust, tsp, tsp::StartScreen};
use tern_sdk::Session;

pub use nocommit::Missing as FirstCommitMissing;
pub use setup::Start as SetupDecision;
pub use trust::Review as TrustReview;

pub(super) enum Input<'a> {
    Screen(&'static TerminalDriver),
    /// The attached page asks the person: the desktop's own, or the paired
    /// one of `collab web serve` with no terminal.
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
            Self::Page { .. } => None,
        }
    }

    fn stop(&self) -> Option<&AtomicBool> {
        match self {
            Self::Page { stop, .. } => Some(stop),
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
                Some(session) => setup::run(StartScreen::tern(session, setup::TITLE).with_project(&paths.root), setup::LoginSite::Tern),
                None => (terminal.setup)(paths),
            },
            Self::Page { inbox, stop, pending } => {
                pending.map_or(Ok(()), |notify| notify())?;
                let site = if pending.is_some() { setup::LoginSite::Desktop } else { setup::LoginSite::Web };
                setup::run(StartScreen::page(inbox, stop, setup::TITLE, "start.setup").with_project(&paths.root), site)
            }
        }
    }

    pub(super) fn first_commit(&self, paths: &Paths, mut session: Option<&mut Session<tsp::Msg>>) -> io::Result<bool> {
        use nocommit::{CommitMode, Next};
        let missing = match self.stop() {
            Some(stop) => nocommit::needed_stoppable(paths, stop)?,
            None => {
                let interrupt = crate::platform::proc::Interrupt::catch();
                nocommit::needed_stoppable(paths, interrupt.flag())?
            }
        };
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
