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

pub(super) const STEP_NAMES: [&str; 4] = ["Claude Code", "OpenAI", "MCP server", "Stoolap DB"];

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

    pub(super) fn line(self, step: usize) -> String {
        let name = STEP_NAMES[step];
        match self {
            Self::Members { stopped, all_stopped: true } => format!("{name}: {stopped} stopped"),
            Self::Members { stopped, all_stopped: false } => format!("{name}: only {stopped} stopped. Check logs."),
            Self::Mcp { shell_signals: 1, stopped: true } => format!("{name}: stopped · 1 shell group signaled"),
            Self::Mcp { shell_signals, stopped: true } => format!("{name}: stopped · {shell_signals} shell groups signaled"),
            Self::Mcp { stopped: false, .. } => format!("{name}: did not stop. Check logs."),
            Self::Database(took) if took.as_millis() == 0 => format!("{name}: closed in <1 ms"),
            Self::Database(took) => format!("{name}: closed in {} ms", took.as_millis()),
            Self::Failed => format!("{name}: did not close. Check logs."),
        }
    }
}

#[derive(Default)]
pub(super) struct Progress {
    pub(super) outcomes: [Option<Outcome>; 4],
    visible: usize,
    last_step: Duration,
}

pub(super) struct ProgressFrame {
    pub(super) lit: u32,
    pub(super) visible: usize,
    pub(super) next: Option<Duration>,
}

impl Progress {
    pub(super) fn result_title(&self, result: &io::Result<()>) -> &'static str {
        if result.is_err() || self.outcomes.into_iter().flatten().any(Outcome::failed) { "Collab could not close cleanly." } else { "Collab closed." }
    }

    pub(super) fn finish(&mut self) {
        for outcome in &mut self.outcomes {
            outcome.get_or_insert(Outcome::Failed);
        }
    }

    pub(super) fn frame(&mut self, elapsed: Duration, finished: bool) -> ProgressFrame {
        // After a stall, give each overdue step its own visible frame. Do not
        // add time to the normal schedule, which spaces steps a quarter apart.
        let deadline = |visible, last_step| (Dissolve::TOTAL * (visible as u32 + 1) / 4).max(last_step + Duration::from_millis(32));
        if self.outcomes.get(self.visible).is_some_and(Option::is_some) && elapsed >= deadline(self.visible, self.last_step) {
            self.visible += 1;
            self.last_step = elapsed;
        }
        let (lit, dot_at) = if elapsed >= Dissolve::TOTAL && (!finished || self.visible < STEP_NAMES.len()) {
            (Dissolve::frame(Dissolve::TOTAL - Duration::from_nanos(1)).0, None)
        } else {
            Dissolve::frame(elapsed)
        };
        let step_at = self.outcomes.get(self.visible).filter(|o| o.is_some()).map(|_| deadline(self.visible, self.last_step));
        ProgressFrame { lit, visible: self.visible, next: dot_at.into_iter().chain(step_at).min() }
    }

    pub(super) fn lines(&self, visible: usize) -> impl Iterator<Item = (String, bool)> + '_ {
        STEP_NAMES.iter().enumerate().map(move |(i, name)| match self.outcomes[i].filter(|_| i < visible) {
            Some(outcome) => (outcome.line(i), false),
            None => (format!("{name}: waiting"), true),
        })
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) confirming: bool,
    pub(super) confirmed: bool,
    pub(super) openai_before: harness::provider::Estimate,
    pub(super) claude_api: f64,
    pub(super) steps: [Option<Outcome>; 4],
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
                .map(|l| format!("{}: {:.0}% left", limit_window(&l.name).1, (1.0 - l.used).clamp(0.0, 1.0) * 100.0))
                .peekable();
            if limits.peek().is_none() { "limits not reported".into() } else { limits.collect::<Vec<_>>().join(" · ") }
        };
        let mut usage = Vec::new();
        if members.iter().any(|a| a.harness == harness::Kind::OpenAi) {
            let api = &self.hub.api_spend;
            let words = if api.is_api() {
                let spent = api.group().api.since(self.close_screen.openai_before);
                format!("API · {} this run", api_estimate(spent))
            } else if self.spend_plan_active(&members) {
                format!("ChatGPT plan · {}", plan("OpenAI"))
            } else {
                "not signed in".into()
            };
            usage.push(format!("OpenAI: {words}"));
        }
        if let Some(route) = claude_route(&members) {
            let words = match route {
                Paid::Api => format!("API · ${:.2} recorded this run", self.close_screen.claude_api),
                Paid::Plan => format!("subscription · {}", plan("Claude")),
                _ => "login not known".into(),
            };
            usage.push(format!("Claude Code: {words}"));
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

/// Leave room for a complete step, such as the shell-group count, before it appears.
pub(super) const LOG_WIDTH: u16 = setup::BRAND_TEXT_WIDTH;
pub(super) const FORCE_HINT: &str = "Ctrl+C  Exit without waiting";

pub(super) fn log_tail(usage: Option<Vec<String>>, incomplete: bool) -> impl Iterator<Item = Line<'static>> {
    let pending = usage.is_none();
    usage
        .into_iter()
        .flatten()
        .map(Line::from)
        .chain(pending.then(Line::default))
        .chain(pending.then(|| FORCE_HINT.into()))
        .chain((pending && incomplete).then(|| "Unfinished work may be lost.".into()))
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
        let usage = "OpenAI: ChatGPT plan · limits not reported";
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
        for width in [40, 200] {
            let left = usize::from((width - LOG_WIDTH.min(width - 4)) / 2);
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
            for (title, db, usage) in [
                ("Closing Collab…", "Stoolap DB: waiting", None),
                ("Collab closed.", "Stoolap DB: closed in 123456 ms", Some("OpenAI: API · at least $0.15 this run")),
            ] {
                let log = "MCP server: stopped · 17 shell groups signaled";
                term.draw(|f| {
                    let mut lines = vec![Line::from(title).centered(), log.into(), db.into()];
                    lines.extend(log_tail(usage.map(|line| vec![line.to_owned()]), true));
                    draw(f, lines, 0, Some(LOG_WIDTH));
                })
                .unwrap();
                let buffer = term.backend().buffer();
                let rows: Vec<String> = (0..30).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect()).collect();
                let at = |text: &str| {
                    let row = rows.iter().find(|row| row.trim_start().starts_with(text)).unwrap_or_else(|| panic!("{text}: {rows:#?}"));
                    row.len() - row.trim_start().len()
                };
                assert_eq!(at(title), usize::from(width / 2) - title.chars().count() / 2);
                assert_eq!(at("MCP server:"), left);
                assert_eq!(at(db), left);
                if usage.is_some() {
                    assert_eq!(at("OpenAI: API"), left);
                    assert!(!rows.iter().any(|row| row.contains("Ctrl+C")));
                } else {
                    assert_eq!(at(FORCE_HINT), left);
                    assert_eq!(at("Unfinished work may be lost."), left);
                    let hint = rows.iter().position(|row| row.contains(FORCE_HINT)).unwrap();
                    assert!(rows[hint - 1].trim().is_empty());
                }
                if width == 40 {
                    assert_eq!(at("groups signaled"), left);
                }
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
            assert_ne!(logo_mask(mask, true), logo_mask(lit, true), "a dot must show in the compact mark");
            assert_ne!(logo_mask(mask, false), logo_mask(lit, false), "a dot must show in the full mark");
            (at, gap, mask) = (next, next - at, lit);
        }
        assert_eq!(at, Dissolve::TOTAL);
        assert_eq!(Dissolve::TOTAL, Duration::from_millis(1250));
        assert_eq!(Dissolve::frame(at), (0, None));
    }

    #[test]
    fn completed_work_appears_one_step_per_quarter() {
        let outcomes = [
            Some(Outcome::Members { stopped: 2, all_stopped: true }),
            Some(Outcome::Members { stopped: 0, all_stopped: true }),
            Some(Outcome::Mcp { shell_signals: 1, stopped: true }),
            Some(Outcome::Database(Duration::from_millis(12))),
        ];
        let mut progress = Progress { outcomes, ..Default::default() };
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
                ("OpenAI: 0 stopped".into(), false),
                ("MCP server: waiting".into(), true),
                ("Stoolap DB: waiting".into(), true)
            ]
        );
        assert_eq!(progress.frame(3 * half / 2, true).visible, 3);
        assert_eq!(progress.lines(3).nth(2), Some(("MCP server: stopped · 1 shell group signaled".into(), false)));
        let final_frame = progress.frame(Dissolve::TOTAL, true);
        assert_eq!((final_frame.lit, final_frame.visible, final_frame.next), (0, 4, None));
        assert_eq!(progress.lines(4).last(), Some(("Stoolap DB: closed in 12 ms".into(), false)));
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
    fn close_usage_only_shows_the_current_routes_and_api_costs_this_run() {
        use harness::provider::{Estimate, Total};

        let mut app = App::offline(&["alice", "bob"]);
        app.agents[1].harness = harness::Kind::OpenAi;
        app.agents[1].status = Status::Working;
        app.agents[0].init = Some(agents::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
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
        assert_eq!(summary.usage, ["OpenAI: API · at least $0.15 this run", "Claude Code: API · $0.25 recorded this run"]);

        ledger.select_api(false);
        assert_eq!(app.close_summary().usage[0], "OpenAI: not signed in");
        app.sign_stamp.2 = true;
        app.limits.push(agents::Limit { name: format!("{OPENAI_LIMIT}five_hour"), used: 0.4, resets: 0, status: String::new() });
        app.limits.push(agents::Limit { name: format!("{OPENAI_LIMIT}seven_day"), used: 0.9, resets: 1, status: String::new() });
        assert_eq!(app.close_summary().usage[0], "OpenAI: ChatGPT plan · 5-hour: 60% left");
    }
}
