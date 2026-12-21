//! Decision visibility and shortcut timing shared by the screen renderers.

use std::time::{Duration, Instant};

use super::App;

/// The decision targeted by a raw key in the last frame.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Decision {
    Ask(u64),
    Poll(i64),
    Plan(i64),
}

impl Decision {
    pub(super) fn slot(self) -> usize {
        match self {
            Self::Ask(_) => 0,
            Self::Poll(_) => 1,
            Self::Plan(_) => 2,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum DecisionFrame {
    Drawn(Instant),
    AwaitingAck(u64),
}

pub(super) type ShownDecisions = std::cell::Cell<[Option<(Decision, DecisionFrame)>; 3]>;

impl App {
    pub(super) fn show_decisions(&self, shown: [Option<Decision>; 3], now: Instant) {
        self.record_decisions(shown, DecisionFrame::Drawn(now));
    }

    pub(super) fn record_decisions(&self, shown: [Option<Decision>; 3], frame: DecisionFrame) {
        let old = self.surface.shown_decisions.get();
        let next = std::array::from_fn(|i| {
            shown[i].map(|id| {
                old[i]
                    .filter(|(before, held)| *before == id && !matches!((*held, frame), (DecisionFrame::AwaitingAck(_), DecisionFrame::Drawn(_))))
                    .unwrap_or((id, frame))
            })
        });
        if next != old {
            self.surface.shown_decisions.set(next);
        }
    }

    pub(super) fn ack_decisions(&self, seq: u64, at: Instant) {
        let old = self.surface.shown_decisions.get();
        let next = old.map(|entry| match entry {
            Some((id, DecisionFrame::AwaitingAck(frame))) if seq >= frame => Some((id, DecisionFrame::Drawn(at))),
            _ => entry,
        });
        if next != old {
            self.surface.shown_decisions.set(next);
        }
    }

    pub(super) fn decision_is_ready(&self, decision: Decision, now: Instant) -> bool {
        matches!(self.surface.shown_decisions.get()[decision.slot()],
            Some((shown, DecisionFrame::Drawn(since))) if shown == decision && now.duration_since(since) >= Duration::from_millis(300))
    }

    pub(super) fn decision_is_shown(&self, decision: Decision) -> bool {
        self.surface.shown_decisions.get()[decision.slot()].is_some_and(|(shown, _)| shown == decision)
    }
}
