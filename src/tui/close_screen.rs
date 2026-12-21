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

pub(super) const LOGO_SVG: &str = include_str!("logo.svg");

pub(super) struct Dissolve;

impl Dissolve {
    // Circle indices in logo.svg, in a fixed scattered order.
    const OUT: [u8; 29] = [17, 3, 22, 9, 26, 14, 5, 24, 11, 1, 19, 27, 7, 16, 12, 25, 2, 21, 8, 28, 4, 20, 13, 6, 23, 0, 18, 10, 15];
    pub(super) const ALL: u32 = (1 << Self::OUT.len()) - 1;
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
pub(super) enum Step {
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Members { stopped: usize, all_stopped: bool },
    Mcp { shell_signals: usize, stopped: bool },
    Database(Duration),
    Failed,
}

impl Outcome {
    pub(super) fn failed(self) -> bool {
        matches!(self, Self::Failed | Self::Members { all_stopped: false, .. } | Self::Mcp { stopped: false, .. })
    }

    pub(super) fn line(self, step: Step) -> String {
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

pub(super) struct Progress {
    pub(super) steps: Vec<(Step, Option<Outcome>)>,
    visible: usize,
    last_step: Duration,
}

impl Default for Progress {
    fn default() -> Self {
        Self::new(&[Step::Claude, Step::OpenAi, Step::Mcp, Step::Database])
    }
}

pub(super) struct ProgressFrame {
    pub(super) lit: u32,
    pub(super) visible: usize,
    pub(super) next: Option<Duration>,
}

impl Progress {
    pub(super) fn new(steps: &[Step]) -> Self {
        Self { steps: steps.iter().map(|&step| (step, None)).collect(), visible: 0, last_step: Duration::ZERO }
    }

    pub(super) fn len(&self) -> usize {
        self.steps.len()
    }

    pub(super) fn set(&mut self, step: Step, outcome: Outcome) {
        if let Some((_, slot)) = self.steps.iter_mut().find(|(s, _)| *s == step) {
            *slot = Some(outcome);
        }
    }

    pub(super) fn result_title(&self, result: &io::Result<()>) -> &'static str {
        if result.is_err() || self.steps.iter().filter_map(|(_, o)| *o).any(Outcome::failed) { "Collab could not close cleanly." } else { "Collab closed." }
    }

    pub(super) fn finish(&mut self) {
        for (_, outcome) in &mut self.steps {
            outcome.get_or_insert(Outcome::Failed);
        }
    }

    pub(super) fn frame(&mut self, elapsed: Duration, finished: bool) -> ProgressFrame {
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

    pub(super) fn lines(&self, visible: usize) -> impl Iterator<Item = (String, bool)> + '_ {
        self.steps.iter().enumerate().map(move |(i, &(step, outcome))| match outcome.filter(|_| i < visible) {
            Some(outcome) => (outcome.line(step), false),
            None => (waiting_line(step), true),
        })
    }

    pub(super) fn terminal_lines(&self, visible: usize, title: &'static str, usage: Option<Vec<String>>, incomplete: bool) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(title).centered()];
        lines.extend(
            self.lines(visible)
                .map(|(line, pending)| Line::styled(line, if pending { Style::default().add_modifier(Modifier::DIM) } else { Style::default() })),
        );
        lines.extend(log_tail(usage, incomplete));
        lines
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) confirming: bool,
    pub(super) confirmed: bool,
    pub(super) openai_before: harness::provider::Estimate,
    pub(super) claude_api: f64,
    pub(super) steps: Vec<(Step, Option<Outcome>)>,
}

pub(super) struct Summary {
    pub(super) working: usize,
    pub(super) usage: Vec<String>,
}

impl Summary {
    pub(super) fn working_line(&self) -> String {
        match self.working {
            0 => "No members are working.".into(),
            1 => "1 member is working.".into(),
            n => format!("{n} members are working."),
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
        } else if k.kind == KeyEventKind::Press && k.code == KeyCode::Char('d') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.close_screen.confirming = false;
            self.close_screen.confirmed = true;
            self.quit = true;
        }
        true
    }

    pub(super) fn close_summary(&self) -> Summary {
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
        if let Some(route) = claude_route(&members) {
            let words = match route {
                Paid::Api => format!("API · ${:.2} this run", self.close_screen.claude_api),
                Paid::Plan => plan("Claude"),
                _ => "login not known".into(),
            };
            push_usage(&mut usage, "Claude", &words);
        }
        if members.iter().any(|a| a.harness.features().billing == harness::Billing::Quota) {
            push_usage(&mut usage, "Antigravity", &plan("Antigravity"));
        }
        Summary { working, usage }
    }

    pub(super) fn draw_close_prompt(&self, f: &mut Frame) {
        let summary = self.close_summary();
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut lines = vec![Line::styled("Close Collab?", bold).centered(), summary.working_line().into()];
        lines.extend(summary.usage.into_iter().map(Line::from));
        lines.push(Line::default());
        lines.push(Line::from(vec![Span::styled("Ctrl+D", bold.fg(LOGO_BLUE)), "  Close    ".into(), Span::styled("Esc", bold), "  Back".into()]).centered());
        draw(f, lines, Dissolve::ALL, None);
    }
}

pub(super) const FORCE_HINT: &str = "Ctrl+C  Exit without waiting";
const UNFINISHED_HINT: &str = "Unfinished work may be lost.";

/// Reserve room for the ordinary results before they appear.
pub(super) struct LogSize {
    pub(super) cells: u16,
    pub(super) text: String,
}

impl LogSize {
    pub(super) fn new(steps: impl IntoIterator<Item = (Step, Outcome)>, mut usage: Vec<String>) -> Self {
        for (step, outcome) in steps {
            usage.push(waiting_line(step));
            usage.push(outcome.line(step));
        }
        usage.extend([FORCE_HINT.into(), UNFINISHED_HINT.into()]);
        let cells = setup::brand_block_width(usage.iter().map(|line| Line::from(line.as_str()).width()).max().unwrap_or(0), 0);
        Self { cells, text: usage.join("\n") }
    }
}

fn waiting_line(step: Step) -> String {
    format!("{}: waiting", step.name())
}

pub(super) fn log_tail(usage: Option<Vec<String>>, incomplete: bool) -> impl Iterator<Item = Line<'static>> {
    let pending = usage.is_none();
    usage
        .into_iter()
        .flatten()
        .map(Line::from)
        .chain(pending.then(Line::default))
        .chain(pending.then(|| FORCE_HINT.into()))
        .chain((pending && incomplete).then(|| UNFINISHED_HINT.into()))
}

pub(super) fn draw(f: &mut Frame, mut lines: Vec<Line<'static>>, lit: u32, stable_width: Option<u16>) {
    // Reserve the same height for confirmation and progress. The mark stays
    // in place as its dots go out.
    const BODY_ROWS: usize = 8;
    lines.resize_with(BODY_ROWS.max(lines.len()), Line::default);
    f.render_widget(setup::branded_mark(lines, lit, stable_width), f.area());
}

pub(super) fn force_key(k: KeyEvent) -> bool {
    k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_confirmation_can_be_wider_than_its_controls() {
        let usage = "Claude: 7-day 10% left · Fable 64% left";
        let controls = "Ctrl+D  Close    Esc  Back";
        for width in [40, 200] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
            term.draw(|f| {
                draw(
                    f,
                    vec![Line::from("Close Collab?").centered(), "No members are working.".into(), usage.into(), Line::from(controls).centered()],
                    Dissolve::ALL,
                    None,
                );
            })
            .unwrap();
            let buffer = term.backend().buffer();
            let rows: Vec<String> = (0..30).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect()).collect();
            let column = usage.chars().count().min(usize::from(width - 4));
            let left = (usize::from(width) - column) / 2;
            for text in ["No members are working.", usage] {
                for line in super::super::render::wrap(text, column) {
                    assert!(rows.iter().any(|row| row.find(&line) == Some(left)), "{width}: {line}\n{}", rows.join("\n"));
                }
            }
            let key_left = rows.iter().find_map(|row| row.find(controls)).unwrap();
            assert!((2 * key_left + controls.len()).abs_diff(usize::from(width)) <= 1);
        }
    }

    #[test]
    fn close_log_stays_left_in_its_centered_column() {
        let size = LogSize::new(
            [(Step::Mcp, Outcome::Mcp { shell_signals: 17, stopped: true }), (Step::Database, Outcome::Database(Duration::from_millis(999)))],
            vec!["Claude: 7-day 10% left · Fable 64% left".into()],
        );
        for width in [40, 200] {
            let left = usize::from((width - size.cells.min(width - 4)) / 2);
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
            for (title, db, usage) in [
                ("Closing Collab…", "Stoolap DB: waiting", None),
                ("Collab closed.", "Stoolap DB: closed in 123456 ms", Some("Claude: 7-day 10% left · Fable 64% left")),
            ] {
                let log = Outcome::Mcp { shell_signals: 17, stopped: true }.line(Step::Mcp);
                assert_eq!(log, "MCP server: stopped · 17 shells");
                term.draw(|f| {
                    let mut lines = vec![Line::from(title).centered(), log.clone().into(), db.into()];
                    lines.extend(log_tail(usage.map(|line| vec![line.to_owned()]), true));
                    draw(f, lines, 0, Some(size.cells));
                })
                .unwrap();
                let buffer = term.backend().buffer();
                let rows: Vec<String> = (0..30).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect()).collect();
                let at = |text: &str| {
                    let row = rows.iter().find(|row| row.trim_start().starts_with(text)).unwrap_or_else(|| panic!("{text}: {rows:#?}"));
                    row.len() - row.trim_start().len()
                };
                assert_eq!(at(title), usize::from(width / 2) - title.chars().count() / 2);
                assert_eq!(at(&log), left);
                assert_eq!(at(db), left);
                if let Some(usage) = usage {
                    assert_eq!(at("Claude: 7-day"), left);
                    if width >= 80 {
                        assert_eq!(at(usage), left);
                        assert!((2 * left + Line::from(usage).width()).abs_diff(usize::from(width)) <= 1);
                    }
                    assert!(!rows.iter().any(|row| row.contains("Ctrl+C")));
                } else {
                    assert_eq!(at(FORCE_HINT), left);
                    assert_eq!(at("Unfinished work may be lost."), left);
                    let hint = rows.iter().position(|row| row.contains(FORCE_HINT)).unwrap();
                    assert!(rows[hint - 1].trim().is_empty());
                }
            }
        }
    }

    #[test]
    fn short_close_log_centers_and_wraps_an_unexpected_result() {
        let success = Outcome::Database(Duration::from_millis(999));
        let mut progress = Progress::new(&[Step::Mcp, Step::Database]);
        let usage = vec!["Claude: 7-day 10% left".into()];
        let size = LogSize::new([(Step::Mcp, Outcome::Mcp { shell_signals: 0, stopped: true }), (Step::Database, success)], usage.clone());
        assert!(size.cells < setup::BRAND_TEXT_WIDTH);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(101, 30)).unwrap();
        for outcome in [success, Outcome::Failed] {
            progress.set(Step::Database, outcome);
            let line = outcome.line(Step::Database);
            term.draw(|f| draw(f, progress.terminal_lines(2, "Collab closed.", Some(usage.clone()), false), 0, Some(size.cells))).unwrap();
            let rows: Vec<String> = (0..30).map(|y| (0..101).map(|x| term.backend().buffer()[(x, y)].symbol()).collect()).collect();
            let left = usize::from((101 - size.cells) / 2);
            if outcome == success {
                assert!((2 * left + Line::from(line.as_str()).width()).abs_diff(101) <= 1);
            } else {
                assert!(!rows.iter().any(|row| row.contains(&line)));
            }
            for text in super::super::render::wrap(&line, size.cells.into()) {
                assert!(rows.iter().any(|row| row.find(&text) == Some(left)), "{text}: {rows:#?}");
            }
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
        assert_eq!(
            progress.lines(frame.visible).collect::<Vec<_>>(),
            [
                ("Claude Code: 2 stopped".into(), false),
                ("Antigravity: 1 stopped".into(), false),
                ("MCP server: waiting".into(), true),
                ("Stoolap DB: waiting".into(), true)
            ]
        );
        assert_eq!(progress.frame(3 * half / 2, true).visible, 3);
        assert_eq!(progress.lines(3).nth(2), Some(("MCP server: stopped".into(), false)));
        let final_frame = progress.frame(Dissolve::TOTAL, true);
        assert_eq!((final_frame.lit, final_frame.visible, final_frame.next), (0, 4, None));
        assert_eq!(progress.lines(4).last(), Some(("Stoolap DB: closed in 12 ms".into(), false)));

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
        assert_eq!(progress.lines(4).last(), Some(("Stoolap DB: did not close. Check logs.".into(), false)));
    }

    #[test]
    fn close_usage_shortens_routes_includes_antigravity_and_splits_at_separators() {
        use harness::provider::{Estimate, Total};

        let mut app = App::offline(&["alice", "bob", "carbon"]);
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
        assert_eq!(summary.working_line(), "1 member is working.");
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
