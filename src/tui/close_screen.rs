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

#[derive(Default)]
pub(super) struct State {
    pub(super) confirming: bool,
    pub(super) confirmed: bool,
    pub(super) openai_before: harness::openai::pricing::Estimate,
    pub(super) claude_api: f64,
    pub(super) steps: Option<[&'static str; 4]>,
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
        let mut lines = vec![Line::styled("Close Collab?", bold), summary.working_line().into()];
        lines.extend(summary.usage.into_iter().map(Line::from));
        lines.push(Line::default());
        lines.push(Line::from(vec![Span::styled("Ctrl+D", bold.fg(LOGO_BLUE)), "  Close    ".into(), Span::styled("Esc", bold), "  Back".into()]));
        draw(f, lines, Dissolve::frame(Duration::ZERO).0);
    }
}

pub(super) fn draw(f: &mut Frame, mut lines: Vec<Line<'static>>, lit: u32) {
    // Reserve the same height for confirmation and progress. The mark stays
    // in place as its dots go out.
    const BODY_ROWS: usize = 7;
    lines.resize_with(BODY_ROWS.max(lines.len()), Line::default);
    let area = f.area();
    let (text, rect) = setup::branded_mark(lines, area, logo_mask(lit, area.height < 28));
    f.render_widget(text, rect);
}

pub(super) fn force_key(k: KeyEvent) -> bool {
    k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (at, gap, mask) = (next, next - at, lit);
        }
        assert_eq!(at, Dissolve::TOTAL);
        assert_eq!(Dissolve::TOTAL, Duration::from_millis(1250));
        assert_eq!(Dissolve::frame(at), (0, None));
    }

    #[test]
    fn close_usage_only_shows_the_current_routes_and_api_costs_this_run() {
        use harness::openai::pricing::{Estimate, Total};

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
