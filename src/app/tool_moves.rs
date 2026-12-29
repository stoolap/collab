//! Move a Claude conversation to current tools without changing its old prefix.

use super::*;
use crate::harness::claude::{FirstDelivery, FirstTurn};
use crate::runtime::hub::MemberState;
use crate::runtime::worktree::prompt_file;
use crate::store::tool_moves::ToolMove;

const FIRST: &str = "[collab] You are in a new conversation with the current tools. The summary and the messages after it are a record. They ask for nothing. Act on the message after them.";
const FAILURES: u8 = 2;

#[derive(Default)]
pub(super) struct State {
    moves: HashMap<usize, Phase>,
    failures: HashMap<usize, u8>,
}

enum Phase {
    Summarizing(Summary),
    Ready(ToolMove),
    Closing(ToolMove),
    Launched(ToolMove, f64),
    Cancelled,
}

#[derive(Default)]
struct Summary {
    text: Option<String>,
    tail: Tail,
}

#[derive(Default)]
enum Tail {
    #[default]
    Whole,
    Partial(Option<(String, String)>),
}

impl App {
    fn tool_move_blocked(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.harness != harness::Kind::Claude
            || a.removed
            || a.planning
            || a.has_jobs()
            || a.clear_due
            || a.stopped
            || a.limited
            || self.task_context_enabled(i)
            || self.hold_for_task_context(i)
            || self.hub.read(|s| s.tool_move_blocked(&a.name)).unwrap_or(true)
    }

    pub(super) fn wants_tool_summary(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.can_summarize_for_tools() && !self.delivery.tool_moves.moves.contains_key(&i) && !self.tool_move_exhausted(i) && !self.tool_move_blocked(i)
    }

    pub(super) fn tool_move_exhausted(&self, i: usize) -> bool {
        self.delivery.tool_moves.failures.get(&i).copied().unwrap_or(0) >= FAILURES
    }

    pub(super) fn expect_tool_summary(&mut self, i: usize) {
        self.delivery.tool_moves.moves.insert(i, Phase::Summarizing(Summary::default()));
    }

    pub(super) fn capture_tool_summary(&mut self, i: usize, summary: Option<&str>) -> bool {
        if let Some(Phase::Summarizing(kept)) = self.delivery.tool_moves.moves.get_mut(&i) {
            kept.text = summary.map(str::to_owned);
            true
        } else {
            false
        }
    }

    pub(super) fn tool_summary_tail(&mut self, i: usize, ids: Option<(String, String)>) {
        if let Some(Phase::Summarizing(kept)) = self.delivery.tool_moves.moves.get_mut(&i) {
            kept.tail = Tail::Partial(ids);
        }
    }

    pub(super) fn awaiting_tool_summary(&self, i: usize) -> bool {
        matches!(self.delivery.tool_moves.moves.get(&i), Some(Phase::Summarizing(_)))
    }

    pub(super) fn end_tool_summary(&mut self, i: usize, success: bool) {
        let moves = &mut self.delivery.tool_moves.moves;
        if !matches!(moves.get(&i), Some(Phase::Summarizing(_))) {
            return;
        }
        let Some(Phase::Summarizing(Summary { text, tail })) = moves.remove(&i) else { return };
        if self.tool_move_blocked(i) {
            return;
        }
        let Some(summary) = text.filter(|s| success && !s.trim().is_empty()) else { return self.tool_move_failed(i) };
        match self.stage_tool_move(i, &summary, tail) {
            Ok(Some(m)) => drop(self.delivery.tool_moves.moves.insert(i, Phase::Ready(m))),
            Ok(None) => {}
            Err(e) => {
                self.error(format!("Could not keep the summary for @{}: {e}", self.agents[i].name));
                self.tool_move_failed(i);
            }
        }
    }

    fn stage_tool_move(&self, i: usize, summary: &str, tail: Tail) -> Result<Option<ToolMove>, Box<dyn std::error::Error>> {
        let a = &self.agents[i];
        let Some(old) = a.session.as_ref() else { return Ok(None) };
        let old_cwd = self.hub.read(|s| s.session_cwd(&a.name, old))?;
        let path = FirstTurn::transcript(&self.paths, &a.name, old_cwd.as_deref().map(Path::new).unwrap_or(&a.dir), old)?;
        let mut body = format!("{FIRST}\nPrevious transcript: {}\n\n{summary}", path.display());
        if let Tail::Partial(ids) = tail {
            let (boundary, anchor) = ids.ok_or_else(|| io::Error::other("Claude Code did not identify its partial compaction"))?;
            let messages = FirstTurn::preserved_messages(&path, old, &boundary, &anchor)?;
            if !messages.is_empty() {
                body.push_str("\n\nMessages after the summary, kept whole:\n");
                body.push_str(&messages);
            }
        }
        let cwd = a.dir.to_str().ok_or_else(|| io::Error::other("Claude Code's working directory is not UTF-8"))?;
        let first = FirstTurn::generate()?;
        let old_prompt = match std::fs::read_to_string(prompt_file(&self.paths, &a.name)) {
            Ok(prompt) => Some(prompt),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let m = ToolMove {
            old_session: old.clone(),
            old_prompt,
            cwd: cwd.into(),
            session: first.session_id().into(),
            message: first.message_id().into(),
            body,
            writing: false,
        };
        Ok(self.hub.write(|s| s.stage_tool_move(&a.name, &m))?.then_some(m))
    }

    /// The next wake belongs to the new process, not to the one that wrote the summary.
    pub(super) fn queue_for_tool_move(&self, i: usize) -> bool {
        matches!(self.delivery.tool_moves.moves.get(&i), Some(Phase::Ready(_) | Phase::Closing(_) | Phase::Cancelled))
    }

    /// Returns true while a reset owns the next wake. A launched process
    /// uses the ordinary wake flush to send the first message.
    pub(super) fn tool_move_boundary(&mut self, i: usize) -> bool {
        let a = &self.agents[i];
        match self.delivery.tool_moves.moves.get(&i) {
            Some(Phase::Closing(_) | Phase::Cancelled) => return true,
            Some(Phase::Launched(..)) => {
                if self.paused || self.waiting || self.quit || self.hub.is_stopping() {
                    return true;
                }
                if a.status == Status::Idle && a.joining.is_none() && self.tool_move_blocked(i) {
                    self.agents[i].kill();
                    return true;
                }
                return false;
            }
            Some(Phase::Ready(_)) => {}
            _ => return false,
        }
        if self.paused || self.waiting || self.quit || self.hub.is_stopping() || a.ending || a.is_busy() {
            return true;
        }
        let seen = self.hub.seen(&a.name);
        if !a.queue.iter().any(|(id, text)| *id == 0 || *id > seen || wake::is_question_reply(*id, text)) {
            return false;
        }
        let Some(Phase::Ready(m)) = self.delivery.tool_moves.moves.remove(&i) else { return false };
        if self.tool_move_blocked(i) || a.session.as_deref() != Some(&m.old_session) {
            return self.cancel_ready_tool_move(i, m);
        }
        self.clear_for_tool_move(i);
        if self.agents[i].ending {
            self.delivery.tool_moves.moves.insert(i, Phase::Closing(m));
            true
        } else {
            self.launch_tool_move(i, m)
        }
    }

    fn clear_for_tool_move(&mut self, i: usize) {
        let a = &mut self.agents[i];
        crate::runtime::forward::end_member(&self.hub.personal_mcp, &a.name);
        a.clear();
    }

    fn launch_tool_move(&mut self, i: usize, m: ToolMove) -> bool {
        if self.tool_move_blocked(i) || self.agents[i].dir != Path::new(&m.cwd) {
            self.restore_tool_move(i, &m);
            return self.cancel_ready_tool_move(i, m);
        }
        let name = self.agents[i].name.clone();
        let first = FirstTurn::new(m.session.clone(), m.message.clone());
        let member = name.clone();
        let hub = self.hub.clone();
        let (body, message) = (m.body.clone(), m.message.clone());
        let before_write = Box::new(move |text: &str| {
            if hub.is_stopping() || !hub.write(|s| s.writing_tool_move(&member, &message)).map_err(io::Error::other)? {
                return Err(io::Error::other("The move to the current tools was stopped or blocked."));
            }
            Ok(format!("{body}\n\n{text}"))
        });
        let a = &mut self.agents[i];
        let old_base = a.base();
        let launched = first.and_then(|first| a.start_task_conversation(&self.paths, &self.opts, i, &self.delivery.agent_tx, &first, before_write));
        if let Err(e) = launched {
            a.restore_session_cost(old_base);
            self.error(format!("Could not start @{name}'s conversation with the current tools: {e}"));
            self.restore_tool_move(i, &m);
            self.tool_move_failed(i);
            return self.cancel_ready_tool_move(i, m);
        }
        a.read_due = true;
        self.delivery.tool_moves.moves.insert(i, Phase::Launched(m, old_base));
        if let Some(started) = a.joining {
            if let Some(tx) = self.tx.clone() {
                self.wait_for_member_join(i, started, self.hub.clone(), name, tx);
            } else {
                self.joined(i, started);
            }
        }
        true
    }

    pub(super) fn tool_move_exited(&mut self, i: usize, stopped: bool) -> bool {
        match self.delivery.tool_moves.moves.remove(&i) {
            Some(Phase::Closing(m)) if self.paused || self.waiting || self.quit => {
                self.restore_tool_move(i, &m);
                self.delivery.tool_moves.moves.insert(i, Phase::Ready(m));
                true
            }
            Some(Phase::Closing(m)) => self.launch_tool_move(i, m),
            Some(Phase::Launched(m, old_base)) => {
                if !self.recover_tool_move(i, m) {
                    self.agents[i].restore_session_cost(old_base);
                    if !stopped {
                        self.tool_move_failed(i);
                    }
                }
                stopped || self.resume_tool_move_wakes(i)
            }
            Some(Phase::Summarizing(_)) => {
                self.tool_move_failed(i);
                false
            }
            Some(phase @ Phase::Ready(_)) => {
                self.delivery.tool_moves.moves.insert(i, phase);
                false
            }
            Some(Phase::Cancelled) => {
                if self.agents[i].clear_due {
                    self.clear_member(i);
                }
                true
            }
            None => false,
        }
    }

    pub(super) fn tool_move_session_pending(&self, i: usize) -> bool {
        matches!(self.delivery.tool_moves.moves.get(&i), Some(Phase::Launched(..) | Phase::Cancelled))
    }

    pub(super) fn tool_move_wake_failed(&mut self, i: usize, wakes: Vec<(i64, String)>) {
        let Some(Phase::Launched(m, _)) = self.delivery.tool_moves.moves.get(&i) else { return };
        let a = &mut self.agents[i];
        if self.hub.read(|s| s.pending_tool_move(&a.name)).is_ok_and(|row| row.is_some_and(|row| row.message == m.message && !row.writing)) {
            a.queue = wakes;
        }
        a.kill();
    }

    pub(super) fn tool_move_turn_ended(&mut self, i: usize) {
        if matches!(self.delivery.tool_moves.moves.get(&i), Some(Phase::Launched(..))) {
            // The receipt normally precedes the result. If it did not,
            // settle from the transcript once the process is gone.
            self.agents[i].kill();
        }
    }

    pub(super) fn tool_move_delivered(&mut self, i: usize, session: &str, message: &str) {
        if matches!(self.delivery.tool_moves.moves.get(&i), Some(Phase::Launched(m, _)) if m.session == session && m.message == message)
            && let Some(Phase::Launched(m, _)) = self.delivery.tool_moves.moves.remove(&i)
        {
            self.settle_tool_move(i, &m, true);
        }
    }

    /// True if the move's processes are already stopping.
    pub(super) fn stop_tool_move(&mut self, i: usize) -> bool {
        match self.delivery.tool_moves.moves.remove(&i) {
            Some(Phase::Ready(m)) => self.settle_tool_move(i, &m, false),
            Some(Phase::Closing(m)) => {
                self.restore_tool_move(i, &m);
                self.settle_tool_move(i, &m, false);
                self.delivery.tool_moves.moves.insert(i, Phase::Cancelled);
                return true;
            }
            Some(phase @ (Phase::Launched(..) | Phase::Cancelled)) => {
                self.agents[i].kill();
                self.agents[i].stopped = true;
                self.delivery.tool_moves.moves.insert(i, phase);
                return true;
            }
            _ => {}
        }
        false
    }

    pub(super) fn recover_tool_moves(&mut self) {
        for i in 0..self.agents.len() {
            let name = &self.agents[i].name;
            match self.hub.read(|s| s.pending_tool_move(name)) {
                Ok(Some(m)) if m.writing && self.agents[i].session.as_deref() == Some(&m.old_session) => {
                    self.recover_tool_move(i, m);
                }
                Ok(Some(m)) if self.agents[i].session.as_deref() == Some(&m.old_session) => {
                    self.restore_tool_move(i, &m);
                    self.delivery.tool_moves.moves.insert(i, Phase::Ready(m));
                }
                Ok(Some(m)) => self.settle_tool_move(i, &m, false),
                Ok(None) => {}
                Err(e) => self.error(format!("Could not read @{name}'s move to the current tools: {e}")),
            }
        }
    }

    fn recover_tool_move(&mut self, i: usize, m: ToolMove) -> bool {
        let name = self.agents[i].name.clone();
        let m = match self.hub.read(|s| s.pending_tool_move(&name)) {
            Ok(Some(row)) if row.message == m.message => row,
            Ok(_) => return false,
            Err(e) => {
                self.error(format!("Could not read @{name}'s move to the current tools: {e}"));
                return false;
            }
        };
        let delivered = m.writing
            && matches!(
                FirstTurn::new(m.session.clone(), m.message.clone()).and_then(|first| first.delivery(&self.paths, &name, Path::new(&m.cwd))),
                Ok(FirstDelivery::Present)
            );
        if !delivered {
            self.restore_tool_move(i, &m);
            if m.writing {
                self.member_notice(i, format!("Cannot confirm @{name}'s first message with the current tools. Collab did not send it again."), "member notice");
            }
        }
        self.settle_tool_move(i, &m, delivered);
        delivered
    }

    fn restore_tool_move(&mut self, i: usize, m: &ToolMove) {
        let a = &mut self.agents[i];
        let file = prompt_file(&self.paths, &a.name);
        let restored = match &m.old_prompt {
            Some(prompt) => std::fs::write(file, prompt),
            None => std::fs::remove_file(file).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
        };
        a.session = Some(m.old_session.clone());
        if let Ok(Some((_, origin))) = self.hub.read(|s| s.saved_session(&a.name)) {
            a.origin = origin;
        }
        if let Err(e) = restored {
            self.error(format!("Could not restore @{}'s old prompt: {e}", self.agents[i].name));
        }
    }

    fn settle_tool_move(&mut self, i: usize, m: &ToolMove, delivered: bool) {
        let name = &self.agents[i].name;
        match self.hub.write(|s| s.finish_tool_move(name, m, delivered)) {
            Ok(true) => {
                self.usages.remove(name);
                let _ = std::fs::remove_file(context_file(&self.paths, name));
                self.mcp_cut.remove(name);
                let notice = format!("@{name} moved to a new conversation for new tools and kept its summary.");
                self.agents[i].session = Some(m.session.clone());
                self.agents[i].origin = None;
                self.member_notice(i, notice, "member notice");
            }
            Ok(false) => {}
            Err(e) => self.error(format!("Could not settle @{name}'s move to the current tools: {e}")),
        }
    }

    fn cancel_ready_tool_move(&mut self, i: usize, m: ToolMove) -> bool {
        self.settle_tool_move(i, &m, false);
        self.resume_tool_move_wakes(i)
    }

    fn resume_tool_move_wakes(&mut self, i: usize) -> bool {
        if self.agents[i].status != Status::Exited || self.agents[i].queue.is_empty() || self.waiting || self.paused || self.quit {
            return false;
        }
        for (about, text) in std::mem::take(&mut self.agents[i].queue) {
            self.tell(i, about, text);
        }
        true
    }

    fn tool_move_failed(&mut self, i: usize) {
        let failures = self.delivery.tool_moves.failures.entry(i).or_default();
        *failures += 1;
        if *failures == FAILURES {
            let name = &self.agents[i].name;
            self.member_notice(i, format!("@{name} could not move to the current tools. Use /clear @{name} to start a new conversation."), "member notice");
        }
    }
}

#[cfg(test)]
mod tests;
