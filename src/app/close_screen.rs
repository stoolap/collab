// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The close confirmation, usage summary and shared logo timing.

use super::*;

pub(crate) const LOGO_SVG: &str = include_str!("logo.svg");

pub(crate) struct Dissolve;

impl Dissolve {
    // Circle indices in logo.svg, in a fixed scattered order.
    const OUT: [u8; 29] = [17, 3, 22, 9, 26, 14, 5, 24, 11, 1, 19, 27, 7, 16, 12, 25, 2, 21, 8, 28, 4, 20, 13, 6, 23, 0, 18, 10, 15];
    pub(crate) const ALL: u32 = (1 << Self::OUT.len()) - 1;
    /// The whole dissolve; the steps share it.
    pub(super) const TOTAL: Duration = Duration::from_millis(1250);

    /// The same mask and next deadline for both front ends. One circle
    /// goes per step; the gap shrinks from 39 parts to 17, 812 in all.
    pub(super) fn frame(elapsed: Duration) -> (u32, Option<Duration>) {
        let mut mask = Self::ALL;
        let mut parts = 0;
        for (i, dot) in Self::OUT.into_iter().enumerate() {
            // in 28ths of a part, so each step's weight is whole
            parts += 39 * 28 - 22 * i as u32;
            let at = Self::TOTAL * parts / (812 * 28);
            if elapsed < at {
                return (mask, Some(at));
            }
            mask &= !(1 << dot);
        }
        (mask, None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Claude,
    OpenAi,
    Antigravity,
    Mcp,
    Database,
}

impl Step {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::OpenAi => "OpenAI",
            Self::Antigravity => "Antigravity",
            Self::Mcp => "MCP server",
            Self::Database => "Stoolap DB",
        }
    }

    /// The step's fixed name in a problem's detail.
    fn code(self) -> &'static str {
        match self {
            Self::Claude | Self::OpenAi | Self::Antigravity => "member",
            Self::Mcp => "MCP server",
            Self::Database => "database",
        }
    }

    /// Collab knows only that the wait for the process failed, not why.
    fn unconfirmed_member(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("Collab could not confirm that a Claude Code member stopped."),
            Self::OpenAi => Some("Collab could not confirm that an OpenAI member stopped."),
            Self::Antigravity => Some("Collab could not confirm that an Antigravity member stopped."),
            Self::Mcp | Self::Database => None,
        }
    }
}

/// What the closed screen says when a step failed. The raw error stays in the log.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) title: &'static str,
    pub(crate) next: &'static str,
    pub(crate) detail: String,
    pub(crate) log: String,
}

pub(crate) const PROBLEM_TITLE: &str = "Collab closed, with a problem";

pub(crate) fn stopping(members: usize) -> String {
    match members {
        0 => "Stopping members".into(),
        1 => "Stopping 1 member".into(),
        n => format!("Stopping {n} members"),
    }
}

/// A path under the home folder starts with `~`, so it names no user.
fn short_home(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Members { stopped: usize, all_stopped: bool },
    Mcp { shell_signals: usize, stopped: bool },
    Database(Duration),
    Failed,
}

impl Outcome {
    pub(crate) fn failed(self) -> bool {
        matches!(self, Self::Failed | Self::Members { all_stopped: false, .. } | Self::Mcp { stopped: false, .. })
    }

    pub(crate) fn line(self, step: Step) -> String {
        let name = step.name();
        match self {
            Self::Members { stopped, all_stopped: true } => format!("{name}: {stopped} stopped"),
            Self::Members { stopped, all_stopped: false } => format!("{name}: only {stopped} stopped. Check logs."),
            Self::Mcp { shell_signals: 0, stopped: true } => format!("{name}: stopped"),
            Self::Mcp { shell_signals: 1, stopped: true } => format!("{name}: stopped · 1 shell"),
            Self::Mcp { shell_signals, stopped: true } => format!("{name}: stopped · {shell_signals} shells"),
            Self::Mcp { stopped: false, .. } => format!("{name}: did not stop. Check logs."),
            Self::Database(took) if took.as_millis() == 0 => format!("{name}: closed in <1 ms"),
            Self::Database(took) => format!("{name}: closed in {} ms", took.as_millis()),
            Self::Failed => format!("{name}: did not close. Check logs."),
        }
    }
}

pub(crate) struct Progress {
    pub(crate) steps: Vec<(Step, Option<Outcome>)>,
    visible: usize,
    last_step: Duration,
}

impl Default for Progress {
    fn default() -> Self {
        Self::new(&[Step::Claude, Step::OpenAi, Step::Mcp, Step::Database])
    }
}

pub(crate) struct ProgressFrame {
    pub(crate) lit: u32,
    pub(crate) visible: usize,
    pub(crate) next: Option<Duration>,
}

impl Progress {
    pub(super) fn new(steps: &[Step]) -> Self {
        Self { steps: steps.iter().map(|&step| (step, None)).collect(), visible: 0, last_step: Duration::ZERO }
    }

    pub(super) fn set(&mut self, step: Step, outcome: Outcome) {
        if let Some((_, slot)) = self.steps.iter_mut().find(|(s, _)| *s == step) {
            *slot = Some(outcome);
        }
    }

    /// How many steps ended, for a close that has no animation.
    pub(crate) fn ended(&self) -> usize {
        self.steps.iter().take_while(|(_, outcome)| outcome.is_some()).count()
    }

    pub(crate) fn finish(&mut self) {
        for (_, outcome) in &mut self.steps {
            outcome.get_or_insert(Outcome::Failed);
        }
    }

    pub(crate) fn frame(&mut self, elapsed: Duration, finished: bool) -> ProgressFrame {
        // After a stall, give each overdue step its own visible frame. Do not
        // add time to the normal schedule, which spaces visible steps evenly.
        let total = self.steps.len().max(1) as u32;
        let deadline = |visible, last_step| (Dissolve::TOTAL * (visible as u32 + 1) / total).max(last_step + Duration::from_millis(32));
        if self.steps.get(self.visible).is_some_and(|(_, o)| o.is_some()) && elapsed >= deadline(self.visible, self.last_step) {
            self.visible += 1;
            self.last_step = elapsed;
        }
        let (lit, dot_at) = if elapsed >= Dissolve::TOTAL && (!finished || self.visible < self.steps.len()) {
            (Dissolve::frame(Dissolve::TOTAL - Duration::from_nanos(1)).0, None)
        } else {
            Dissolve::frame(elapsed)
        };
        let step_at = self.steps.get(self.visible).filter(|(_, o)| o.is_some()).map(|_| deadline(self.visible, self.last_step));
        ProgressFrame { lit, visible: self.visible, next: dot_at.into_iter().chain(step_at).min() }
    }

    /// What the close does now, in one line. `members` counts those it stops.
    pub(crate) fn step_line(&self, visible: usize, members: usize) -> String {
        let at = visible.min(self.steps.len().saturating_sub(1));
        let work = match self.steps.get(at) {
            Some((Step::Mcp, _)) => "Stopping the MCP server".into(),
            Some((Step::Database, _)) => "Closing the database".into(),
            _ => stopping(members),
        };
        format!("{work} · step {} of {}", at + 1, self.steps.len())
    }
}

impl Problem {
    /// Why the close was not clean: the failure that matters most as the
    /// notice, every failed step in the detail. `None` after a clean close.
    pub(crate) fn of(steps: &[(Step, Option<Outcome>)], result: &io::Result<()>, data: &Path) -> Option<Self> {
        let failed: Vec<Step> = steps.iter().filter(|(_, outcome)| outcome.is_some_and(Outcome::failed)).map(|&(step, _)| step).collect();
        if result.is_ok() && failed.is_empty() {
            return None;
        }
        let (title, next) = if failed.contains(&Step::Database) {
            ("The database did not close cleanly.", "Saved messages are kept. Collab recovers them at the next start.")
        } else if let Some(title) = failed.iter().find_map(|step| step.unconfirmed_member()) {
            (title, "Its changes so far stay in its worktree. Start Collab again to continue.")
        } else if failed.contains(&Step::Mcp) {
            ("The MCP server did not stop cleanly.", "Saved messages are kept. Start Collab again to continue.")
        } else {
            ("Collab could not finish closing.", "Saved messages are kept. Start Collab again to continue.")
        };
        // One code for all providers' members: name it once.
        let mut codes: Vec<_> = failed.iter().rev().map(|step| step.code()).collect();
        codes.dedup();
        let detail = if codes.is_empty() { "close".into() } else { format!("close · {}", codes.join(", ")) };
        Some(Self { title, next, detail, log: format!("Log: {}", short_home(&data.join("collab.log"), crate::platform::paths::user_home().as_deref())) })
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) confirming: bool,
    pub(crate) confirmed: bool,
    pub(super) openai_before: harness::provider::Estimate,
    pub(super) claude_api: f64,
    pub(crate) steps: Vec<(Step, Option<Outcome>)>,
}

pub(crate) struct Summary {
    pub(super) working: usize,
    pub(crate) usage: Vec<String>,
}

impl Summary {
    pub(crate) fn working_line(&self) -> String {
        match self.working {
            0 => "No members are working.".into(),
            1 => "1 member is working. Closing stops its turn.".into(),
            n => format!("{n} members are working. Closing stops their turns."),
        }
    }
}

fn push_usage(out: &mut Vec<String>, label: &str, detail: &str) {
    let limit = usize::from(setup::BRAND_TEXT_WIDTH);
    let prefix = format!("{label}: ");
    let mut line = String::new();
    for part in detail.split(" · ") {
        if line.is_empty() {
            line.push_str(&prefix);
            line.push_str(part);
        } else if line.chars().count() + 3 + part.chars().count() <= limit {
            line.push_str(" · ");
            line.push_str(part);
        } else {
            out.push(std::mem::take(&mut line));
            line.push_str(&prefix);
            line.push_str(part);
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
}

impl App {
    pub(super) fn ask_to_close(&mut self) {
        self.close_screen.confirming = true;
    }

    pub(super) fn close_key(&mut self, k: KeyEvent) -> bool {
        if !self.close_screen.confirming {
            return false;
        }
        if k.code == KeyCode::Esc {
            self.close_screen.confirming = false;
        } else if !k.repeat && k.code == KeyCode::Char('d') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.close_screen.confirming = false;
            self.close_screen.confirmed = true;
            self.quit = true;
        }
        true
    }

    pub(crate) fn close_summary(&self) -> Summary {
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).collect();
        let working = members.iter().filter(|a| matches!(a.status, Status::Working | Status::Asking)).count();
        let now = chrono::Utc::now().timestamp();
        let plan = |company: &str| {
            let mut limits = shown_limits(&self.limits)
                .filter(|l| limit_window(&l.name).0 == company && l.used.is_finite() && (l.resets <= 0 || l.resets > now))
                .map(|l| {
                    let window = limit_window(&l.name).1;
                    let label = if company == "Claude" { window.strip_suffix(" 7-day").unwrap_or(&window) } else { &window };
                    format!("{label} {:.0}% left", (1.0 - l.used).clamp(0.0, 1.0) * 100.0)
                })
                .peekable();
            if limits.peek().is_none() { "limits not reported".into() } else { limits.collect::<Vec<_>>().join(" · ") }
        };
        let mut usage = Vec::new();
        if members.iter().any(|a| a.harness.features().billing == harness::Billing::Collab) {
            let api = &self.hub.api_spend;
            let words = if api.is_api() {
                let spent = api.group().api.since(self.close_screen.openai_before);
                format!("API · {} this run", api_estimate(spent))
            } else if self.spend_plan_active(&members) {
                plan("OpenAI")
            } else {
                "not signed in".into()
            };
            push_usage(&mut usage, "OpenAI", &words);
        }
        let left_out = unpriced(&members);
        if let Some(route) = claude_route(&members) {
            let words = match route {
                Paid::Api => {
                    let left = left_out.as_ref().map(|names| format!(" · leaves out {names}: {PRICE_UNKNOWN}")).unwrap_or_default();
                    format!("API · ${:.2} this run{left}", self.close_screen.claude_api)
                }
                Paid::Plan => plan("Claude"),
                _ => "login not known".into(),
            };
            push_usage(&mut usage, "Claude", &words);
        } else if left_out.is_some() {
            push_usage(&mut usage, "Claude", PRICE_UNKNOWN);
        }
        if members.iter().any(|a| a.harness.features().billing == harness::Billing::Quota) {
            push_usage(&mut usage, "Antigravity", &plan("Antigravity"));
        }
        Summary { working, usage }
    }
}

pub(crate) const QUESTION: &str = "Close Collab?";
pub(crate) const CLOSING: &str = "Closing Collab…";
pub(crate) const CLOSED: &str = "Collab closed.";
pub(crate) const FORCE_HINT: [&str; 2] = ["Ctrl+C", "Exit without waiting"];
pub(crate) const UNFINISHED_HINT: &str = "Unfinished work may be lost.";

pub(crate) fn force_key(k: KeyEvent) -> bool {
    k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::close_terminal::{closed_lines, closing_lines, draw};
    use crate::tui::render::logo_mask;
    use ratatui::text::Line;

    fn rows(width: u16, lines: Vec<Line<'static>>) -> Vec<String> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
        term.draw(|f| draw(f, lines, 0)).unwrap();
        let buffer = term.backend().buffer();
        (0..30).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect()).collect()
    }

    #[test]
    fn the_close_centers_its_step_and_keeps_its_title_in_place() {
        let step = Progress::default().step_line(0, 2);
        let hint = FORCE_HINT.join("  ");
        for width in [40, 101] {
            let closing = rows(width, closing_lines(step.clone(), true));
            for text in [CLOSING, &step, &hint, UNFINISHED_HINT] {
                let row = closing.iter().find(|row| row.contains(text)).unwrap_or_else(|| panic!("{text}: {closing:#?}"));
                let (left, right) = (row.chars().count() - row.trim_start().chars().count(), row.chars().count() - row.trim_end().chars().count());
                assert!(left.abs_diff(right) <= 1, "{row:?}");
            }
            let closed = rows(width, closed_lines(None, vec!["Claude: 7-day 10% left".into()]));
            let at = |rows: &[String], text: &str| rows.iter().position(|row| row.contains(text));
            assert_eq!(at(&closing, CLOSING), at(&closed, CLOSED));
            assert!(at(&closed, "Claude: 7-day 10% left").is_some() && at(&closed, "Ctrl+C").is_none());
            assert_eq!(at(&rows(width, closing_lines(step.clone(), false)), UNFINISHED_HINT), None);
        }
    }

    #[test]
    fn a_problem_wraps_and_loses_no_word_in_the_terminal() {
        let steps = [(Step::Claude, Some(Outcome::Members { stopped: 0, all_stopped: false })), (Step::Database, Some(Outcome::Failed))];
        let data = Path::new("/srv/customers/northwind/warehouse-inventory-service/collab-data");
        let words = |text: String| text.split_whitespace().collect::<String>();
        for width in [40, 100] {
            let problem = Problem::of(&steps, &Ok(()), data).unwrap();
            let said = words([PROBLEM_TITLE, problem.title, problem.next, &problem.detail, &problem.log].concat());
            let drawn = words(rows(width, closed_lines(Some(problem), Vec::new())).concat());
            assert!(drawn.ends_with(&said), "{drawn}");
        }
    }

    #[test]
    fn logo_loses_one_circle_at_a_time_in_accelerating_steps() {
        assert_eq!(LOGO_SVG.matches("<circle ").count(), Dissolve::OUT.len());
        assert_eq!(Dissolve::frame(Duration::from_millis(60)).0, Dissolve::ALL);
        assert_eq!(Dissolve::frame(Duration::from_millis(61)).0, Dissolve::ALL ^ (1 << 17));
        assert_eq!(Dissolve::frame(Duration::from_millis(119)).0, Dissolve::ALL ^ (1 << 17) ^ (1 << 3));
        let (mut at, mut gap, mut mask) = (Duration::ZERO, Duration::MAX, Dissolve::ALL);
        for _ in 0..Dissolve::OUT.len() {
            let next = Dissolve::frame(at).1.unwrap();
            assert!(next - at < gap);
            let lit = Dissolve::frame(next).0;
            assert_eq!((mask ^ lit).count_ones(), 1);
            assert_ne!(logo_mask(mask), logo_mask(lit), "a dot must show in the mark");
            (at, gap, mask) = (next, next - at, lit);
        }
        assert_eq!(at, Dissolve::TOTAL);
        assert_eq!(Dissolve::TOTAL, Duration::from_millis(1250));
        assert_eq!(Dissolve::frame(at), (0, None));
    }

    #[test]
    fn welcome_logo_shows_every_circle_as_it_blooms() {
        let mut prev = super::super::render::logo(0);
        for shown in 1..=Dissolve::OUT.len() {
            let mark = super::super::render::logo(shown);
            assert_ne!(mark, prev, "circle {shown} must add to the mark");
            prev = mark;
        }
        assert_eq!(prev, logo_mask(Dissolve::ALL));
    }

    #[test]
    fn completed_work_appears_evenly_across_present_steps() {
        let mut progress = Progress::new(&[Step::Claude, Step::Antigravity, Step::Mcp, Step::Database]);
        progress.set(Step::Claude, Outcome::Members { stopped: 2, all_stopped: true });
        progress.set(Step::Antigravity, Outcome::Members { stopped: 1, all_stopped: true });
        progress.set(Step::Mcp, Outcome::Mcp { shell_signals: 0, stopped: true });
        progress.set(Step::Database, Outcome::Database(Duration::from_millis(12)));
        let first = progress.frame(Duration::ZERO, true);
        assert_eq!((first.lit, first.visible), (Dissolve::ALL, 0));
        let half = Dissolve::TOTAL / 2;
        let first_quarter = progress.frame(half / 2, true);
        assert_eq!(first_quarter.visible, 1);
        let frame = progress.frame(half, true);
        assert_eq!((frame.lit, frame.visible), (Dissolve::frame(half).0, 2));
        assert_eq!(progress.step_line(frame.visible, 3), "Stopping the MCP server · step 3 of 4");
        assert_eq!(progress.frame(3 * half / 2, true).visible, 3);
        let final_frame = progress.frame(Dissolve::TOTAL, true);
        assert_eq!((final_frame.lit, final_frame.visible, final_frame.next), (0, 4, None));

        // The terminal prints these after the screen closed.
        assert_eq!(Outcome::Members { stopped: 2, all_stopped: true }.line(Step::Claude), "Claude Code: 2 stopped");
        assert_eq!(Outcome::Mcp { shell_signals: 0, stopped: true }.line(Step::Mcp), "MCP server: stopped");
        assert_eq!(Outcome::Database(Duration::from_millis(12)).line(Step::Database), "Stoolap DB: closed in 12 ms");
        assert_eq!(Outcome::Mcp { shell_signals: 1, stopped: true }.line(Step::Mcp), "MCP server: stopped · 1 shell");
        assert_eq!(Outcome::Mcp { shell_signals: 17, stopped: true }.line(Step::Mcp), "MCP server: stopped · 17 shells");
        assert_eq!(Outcome::Mcp { shell_signals: 3, stopped: false }.line(Step::Mcp), "MCP server: did not stop. Check logs.");
        assert_eq!(Outcome::Members { stopped: 1, all_stopped: false }.line(Step::Antigravity), "Antigravity: only 1 stopped. Check logs.");

        let mut three = Progress::new(&[Step::Claude, Step::Mcp, Step::Database]);
        three.set(Step::Claude, Outcome::Members { stopped: 3, all_stopped: true });
        three.set(Step::Mcp, Outcome::Mcp { shell_signals: 17, stopped: true });
        three.set(Step::Database, Outcome::Database(Duration::ZERO));
        assert_eq!(three.frame(Dissolve::TOTAL / 3, true).visible, 1);
        assert_eq!(three.frame(2 * Dissolve::TOTAL / 3, true).visible, 2);
        assert_eq!(three.frame(Dissolve::TOTAL, true).visible, 3);
    }

    #[test]
    fn late_steps_keep_the_last_dot_and_do_not_appear_together() {
        let mut progress = Progress::default();
        let late = Dissolve::TOTAL + Duration::from_secs(1);
        let waiting = progress.frame(late, false);
        assert_eq!((waiting.lit.count_ones(), waiting.visible, waiting.next), (1, 0, None));
        // A failed worker can end with no outcomes. Do not mark them as saved.
        progress.finish();
        let first = progress.frame(late, true);
        assert_eq!((first.lit.count_ones(), first.visible), (1, 1));
        assert_eq!(progress.frame(late, true).visible, 1);
        let second = progress.frame(first.next.unwrap(), true);
        assert_eq!((second.lit.count_ones(), second.visible), (1, 2));
        let third = progress.frame(second.next.unwrap(), true);
        assert_eq!((third.lit.count_ones(), third.visible), (1, 3));
        let last = progress.frame(third.next.unwrap(), true);
        assert_eq!((last.lit, last.visible), (0, 4));
        assert_eq!(progress.steps.last().unwrap().1.unwrap().line(Step::Database), "Stoolap DB: did not close. Check logs.");
    }

    #[test]
    fn the_question_says_whose_turns_closing_stops() {
        let line = |working| Summary { working, usage: Vec::new() }.working_line();
        assert_eq!(line(0), "No members are working.");
        assert_eq!(line(1), "1 member is working. Closing stops its turn.");
        assert_eq!(line(2), "2 members are working. Closing stops their turns.");
    }

    #[test]
    fn one_line_names_the_step_that_runs() {
        let progress = Progress::default();
        assert_eq!(progress.step_line(0, 2), "Stopping 2 members · step 1 of 4");
        assert_eq!(progress.step_line(1, 1), "Stopping 1 member · step 2 of 4");
        assert_eq!(progress.step_line(2, 2), "Stopping the MCP server · step 3 of 4");
        assert_eq!(progress.step_line(3, 2), "Closing the database · step 4 of 4");
        assert_eq!(progress.step_line(4, 2), "Closing the database · step 4 of 4", "the last dot waits on the last step");
        assert_eq!(Progress::default().step_line(0, 0), "Stopping members · step 1 of 4");
    }

    #[test]
    fn a_problem_shows_the_worst_failure_and_names_each_failed_step() {
        let data = Path::new("/srv/collab/data");
        let (clean, failed) = (Ok(()), Err(io::Error::other("raw error text")));
        let progress = |claude, openai, mcp, database| {
            let mut progress = Progress::default();
            progress.set(Step::Claude, Outcome::Members { stopped: 1, all_stopped: claude });
            progress.set(Step::OpenAi, Outcome::Members { stopped: 1, all_stopped: openai });
            progress.set(Step::Mcp, Outcome::Mcp { shell_signals: 0, stopped: mcp });
            progress.set(Step::Database, if database { Outcome::Database(Duration::ZERO) } else { Outcome::Failed });
            progress
        };
        assert_eq!(Problem::of(&progress(true, true, true, true).steps, &clean, data), None);
        for (steps, title, detail) in [
            ([true, true, true, false], "The database did not close cleanly.", "close · database"),
            ([false, false, false, false], "The database did not close cleanly.", "close · database, MCP server, member"),
            ([false, true, false, true], "Collab could not confirm that a Claude Code member stopped.", "close · MCP server, member"),
            ([true, false, true, true], "Collab could not confirm that an OpenAI member stopped.", "close · member"),
            ([true, true, false, true], "The MCP server did not stop cleanly.", "close · MCP server"),
            ([true, true, true, true], "Collab could not finish closing.", "close"),
        ] {
            let [claude, openai, mcp, database] = steps;
            let problem = Problem::of(&progress(claude, openai, mcp, database).steps, &failed, data).unwrap();
            assert_eq!((problem.title, problem.detail.as_str()), (title, detail));
            assert_eq!(problem.log, format!("Log: {}", data.join("collab.log").display()));
            assert!(!format!("{problem:?}").contains("raw error text"));
        }
        // A step can fail while the close itself reports success.
        assert!(Problem::of(&progress(true, true, false, true).steps, &clean, data).is_some());
    }

    #[test]
    fn a_path_under_the_home_folder_names_no_user() {
        let home = Path::new("/home/ada");
        let log = home.join(".collab").join("app").join("collab.log");
        assert_eq!(short_home(&log, Some(home)), Path::new("~").join(".collab").join("app").join("collab.log").display().to_string());
        assert_eq!(short_home(&log, Some(Path::new("/home/ad"))), log.display().to_string());
        assert_eq!(short_home(&log, None), log.display().to_string());
    }

    #[test]
    fn close_usage_shortens_routes_includes_antigravity_and_splits_at_separators() {
        use harness::provider::{Estimate, Total};

        let mut app = App::offline(&["alice", "bob", "cobalt"]);
        app.agents[1].harness = harness::Kind::OpenAi;
        app.agents[1].status = Status::Working;
        app.agents[2].harness = harness::Kind::Antigravity;
        app.agents[0].init = Some(member_types::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
        app.agents[0].api_spent = 93.0;
        app.close_screen.claude_api = 0.25;
        let request = |output| Total { api: Estimate::count("gpt-5.4", 1, [0, 0, output], 0), ..Default::default() };
        let ledger = &app.hub.api_spend;
        ledger.record("bob", request(600_000));
        app.close_screen.openai_before = ledger.group().api;
        ledger.select_api(true);
        ledger.record("bob", request(10_000));
        let summary = app.close_summary();
        assert_eq!(summary.working_line(), "1 member is working. Closing stops its turn.");
        assert_eq!(summary.usage, ["OpenAI: API · at least $0.15 this run", "Claude: API · $0.25 this run", "Antigravity: limits not reported"]);

        ledger.select_api(false);
        assert_eq!(app.close_summary().usage[0], "OpenAI: not signed in");
        app.sign_stamp.2 = true;
        app.limits.push(member_types::Limit { name: format!("{OPENAI_LIMIT}five_hour"), used: 0.4, resets: 0, status: String::new() });
        app.limits.push(member_types::Limit { name: format!("{OPENAI_LIMIT}seven_day"), used: 0.9, resets: 1, status: String::new() });
        assert_eq!(app.close_summary().usage[0], "OpenAI: 5-hour 60% left");

        app.agents[0].init = Some(member_types::Init { key_source: "none".into(), ..Default::default() });
        app.agents[0].login = Paid::Plan;
        app.limits.push(member_types::Limit { name: "seven_day".into(), used: 0.9, resets: 0, status: String::new() });
        app.limits.push(member_types::Limit { name: "seven_day_overage_included".into(), used: 0.36, resets: 0, status: String::new() });
        app.limits.push(member_types::Limit { name: format!("{}Gemini", spend::ANTIGRAVITY_LIMIT), used: 0.1, resets: 0, status: String::new() });
        assert_eq!(app.close_summary().usage, ["OpenAI: 5-hour 60% left", "Claude: 7-day 10% left · Fable 64% left", "Antigravity: Gemini 7-day 90% left"]);

        // Three active Claude windows exceed BRAND_TEXT_WIDTH and break cleanly at " · ".
        app.limits.insert(2, member_types::Limit { name: "five_hour".into(), used: 0.2, resets: 0, status: String::new() });
        app.limits.push(member_types::Limit { name: format!("{}Claude", spend::ANTIGRAVITY_LIMIT), used: 0.2, resets: 0, status: String::new() });
        let summary = app.close_summary();
        assert_eq!(
            summary.usage,
            [
                "OpenAI: 5-hour 60% left",
                "Claude: 5-hour 80% left · 7-day 10% left",
                "Claude: Fable 64% left",
                "Antigravity: Gemini 7-day 90% left",
                "Antigravity: Claude 7-day 80% left",
            ]
        );
        assert!(summary.usage.iter().all(|line| line.chars().count() <= usize::from(setup::BRAND_TEXT_WIDTH)), "{:?}", summary.usage);
    }
}
