//! The notice that every member has finished its turn: one for each stretch
//! of the group's work, once nothing is on its way to a member.

use std::time::{Duration, Instant};

use super::*;

/// How long the group stays idle before the notice. collab holds the notice
/// itself while a check, a wake or the advisor's report is on its way; this
/// is for a wake that has no record yet, as a merge after its approval.
const SETTLE: Duration = Duration::from_secs(5);
/// A failed turn that is tried again within this time still counts as work.
/// The wait for a usage limit is longer.
const RETRY: Duration = Duration::from_secs(15 * 60);

pub(super) struct State {
    /// A member's turn ended since the last notice.
    turn: bool,
    /// A task may have finished since then, with or without a turn.
    task: bool,
    /// Since when the group is idle.
    settled: Option<Instant>,
    pub(super) settle: Duration,
    /// When a member's failed turn is tried again.
    retries: HashMap<usize, Instant>,
}

impl Default for State {
    fn default() -> Self {
        State { turn: false, task: false, settled: None, settle: SETTLE, retries: HashMap::new() }
    }
}

impl State {
    /// Member `i`'s turn ended; `retry` is when a failed one is tried again.
    pub(super) fn turn_ended(&mut self, i: usize, retry: Option<Duration>) {
        self.retries.remove(&i);
        match retry {
            None => (self.turn, self.settled) = (true, None),
            Some(after) if after <= RETRY => {
                self.retries.insert(i, Instant::now() + after);
            }
            Some(_) => {}
        }
    }

    pub(super) fn task_changed(&mut self) {
        (self.task, self.settled) = (true, None);
    }

    /// The person stopped or paused the group, or no screen can tell them.
    pub(super) fn disarm(&mut self) {
        (self.turn, self.task, self.settled) = (false, false, None);
    }
}

impl App {
    /// The text of the notice once the group has been idle long enough, else
    /// how long until then. `shown`: Tern or a page can show it.
    pub(crate) fn idle_tick(&mut self, now: Instant, shown: bool) -> (Option<Duration>, Option<String>) {
        if !self.idle.turn && !self.idle.task {
            return (None, None);
        }
        let local = self.project_control.as_ref().filter(|control| control.watched());
        if self.paused || !shown && local.is_none() {
            self.idle.disarm();
            return (None, None);
        }
        let retries = self.idle.retries.iter().any(|(&i, &at)| at > now && takes_wakes(&self.agents[i]));
        if !self.reports_enabled() || hub::busy(&self.agents) || retries || self.wake_waits() || !self.hub.settled() {
            self.idle.settled = None;
            return (None, None);
        }
        let settled = *self.idle.settled.get_or_insert(now);
        let left = self.idle.settle.saturating_sub(now.saturating_duration_since(settled));
        if !left.is_zero() {
            return (Some(left), None);
        }
        let turn = self.idle.turn;
        self.idle.disarm();
        let (finished, clear) = match self.hub.take_finished() {
            Ok(finished) => finished,
            Err(e) => {
                self.error(format!("could not read the finished tasks: {e}"));
                (0, false)
            }
        };
        let tasks = if finished == 1 { "task" } else { "tasks" };
        let text = match finished {
            // a task was dropped or sent to review, and no member worked
            0 if !turn => return (None, None),
            0 => "All members are idle".to_owned(),
            n if clear => format!("All work finished · {n} {tasks}"),
            n => format!("All members are idle · {n} {tasks} finished"),
        };
        if let Some(control) = self.project_control.as_ref().filter(|control| control.watched()) {
            control.members_idle(text.clone());
        }
        (None, Some(text))
    }
}

/// Collab sends the member what comes for it.
pub(super) fn takes_wakes(a: &Agent) -> bool {
    !a.removed && !a.signed_out && !a.stopped && !a.limited
}
