//! A card that a tool call on collab's own server opens, and the wait for
//! the person's answer to it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::mcp_tools::Approval;
use crate::runtime::{forward::Card, hub::Hub, member::AgentEvent};

/// How long the person has: less than a member's program waits for a call.
pub(crate) const WAIT: Duration = Duration::from_secs(170);

/// Why a card closed without an answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended<E> {
    /// No screen could show it.
    NoScreen,
    Expired,
    /// The screen closed it.
    Closed,
    /// `current` said that the call is over.
    Over(E),
}

/// Shows the card that `event` makes with a request id of `source`, and
/// waits. `current` gives the reason when the call is over. An answer after
/// that reaches no one.
pub(crate) fn ask<E>(
    hub: &Hub,
    member: &str,
    source: &str,
    event: impl FnOnce(String) -> AgentEvent,
    wait: Duration,
    current: &dyn Fn() -> Result<(), E>,
) -> Result<Approval, Ended<E>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    current().map_err(Ended::Over)?;
    let request_id = format!("{source}:{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let event = event(request_id.clone());
    let (answer, rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    if !hub.forwarded(member, Card::Ask { event: Box::new(event), answer, warning: false, stop: cancelled.clone() }) {
        return Err(Ended::NoScreen);
    }
    let until = Instant::now() + wait;
    let picked = loop {
        if let Err(why) = current() {
            break Err(Ended::Over(why));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(Ended::Expired);
        }
        match rx.recv_timeout(left.min(Duration::from_millis(20))) {
            Ok(answer) => break Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err(Ended::Closed),
        }
    };
    if picked.is_err() {
        cancelled.store(true, Ordering::SeqCst);
        let _ = hub.forwarded(member, Card::Closed { request_id, expired: false });
    }
    let picked = picked?;
    current().map_err(Ended::Over)?;
    Ok(picked)
}
