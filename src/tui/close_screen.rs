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

    /// The same mask and next deadline for both front ends. The gap
    /// shrinks from 39 ms to 17 ms, one circle per step over 812 ms.
    pub(super) fn frame(elapsed: Duration) -> (u32, Option<Duration>) {
        let mut mask = Self::ALL;
        let mut at = Duration::ZERO;
        for (i, dot) in Self::OUT.into_iter().enumerate() {
            at += Duration::from_micros(39_000 - 22_000 * i as u64 / 28);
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
        let plan = |company: &str| {
            let mut limits = shown_limits(&self.limits)
                .filter(|l| limit_window(&l.name).0 == company && l.used.is_finite() && (l.resets <= 0 || l.resets > chrono::Utc::now().timestamp()))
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
        let mut lines = vec![Line::styled("Close Collab?", Style::default().add_modifier(Modifier::BOLD)), summary.working_line().into()];
        lines.extend(summary.usage.into_iter().map(Line::from));
        lines.push(Line::default());
        lines.push("Ctrl+D  Close    Esc  Back".into());
        draw(f, lines, Dissolve::frame(Duration::ZERO).0);
    }
}

pub(super) fn draw(f: &mut Frame, lines: Vec<Line<'static>>, lit: u32) {
    let (text, rect) = setup::branded_mark(lines, f.area(), logo_mask(lit));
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
        assert_eq!(Dissolve::frame(Duration::from_millis(38)).0, Dissolve::ALL);
        assert_eq!(Dissolve::frame(Duration::from_millis(39)).0, Dissolve::ALL ^ (1 << 17));
        assert_eq!(Dissolve::frame(Duration::from_millis(80)).0, Dissolve::ALL ^ (1 << 17) ^ (1 << 3));
        let (mut at, mut gap, mut mask) = (Duration::ZERO, Duration::MAX, Dissolve::ALL);
        for _ in 0..Dissolve::OUT.len() {
            let next = Dissolve::frame(at).1.unwrap();
            assert!(next - at < gap);
            let lit = Dissolve::frame(next).0;
            assert_eq!((mask ^ lit).count_ones(), 1);
            (at, gap, mask) = (next, next - at, lit);
        }
        assert!((Duration::from_millis(600)..=Duration::from_secs(1)).contains(&at));
        assert_eq!(Dissolve::frame(at), (0, None));
    }
}
