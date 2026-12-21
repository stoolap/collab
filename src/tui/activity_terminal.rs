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

use chrono::Local;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::activity::{Activity, Calendar, METRIC, WEEKDAYS, WEEKS};

fn glyph(level: u8) -> char {
    ['·', '░', '▒', '▓', '█'][usize::from(level)]
}

impl Calendar {
    pub(super) fn terminal_rows(&self, width: usize) -> Vec<Line<'static>> {
        let width = width.max(1);
        let weeks = self.weeks;
        let dates = self.dates();
        let mut rows = Vec::new();
        if let Some(gap) = width.checked_sub("Activity ".len() + dates.chars().count()) {
            rows.push(Line::raw(format!("Activity {}{dates}", " ".repeat(gap))));
        } else {
            rows.extend(super::wrap("Activity", width).into_iter().map(Line::raw));
            rows.extend(super::wrap(&dates, width).into_iter().map(Line::raw));
        }
        if width >= 4 {
            // each day takes two columns
            let step = 2;
            let span = weeks * step;
            let mut labels = String::from("  ");
            let mut used = 0;
            for (week, name) in self.months() {
                let column = (week * step).min(span.saturating_sub(name.len()));
                if (used == 0 || column > used) && column + name.len() <= span {
                    labels.push_str(&" ".repeat(column - used));
                    labels.push_str(&name);
                    used = column + name.len();
                }
            }
            rows.push(Line::raw(labels));
            for (row, label) in self.cells.iter().zip(WEEKDAYS) {
                let cells: String = row[..weeks].iter().flat_map(|&n| std::iter::repeat_n(n.map_or(' ', glyph), step)).collect();
                rows.push(Line::from(vec![Span::raw(format!("{label:<2}")), Span::styled(cells, Style::default().fg(Color::Cyan))]));
            }
        }
        rows.extend(super::wrap(METRIC, width).into_iter().map(Line::raw));
        rows.extend(super::wrap(&self.summary(), width).into_iter().map(Line::raw));
        rows.extend(super::wrap("Less ·░▒▓█ More", width).into_iter().map(Line::raw));
        rows
    }
}

/// The weeks that fit a terminal panel `width` columns wide, two columns a
/// day after the weekday labels.
pub(super) fn terminal_weeks(width: usize) -> usize {
    (width.saturating_sub(2) / 2).clamp(1, WEEKS)
}

impl Activity {
    pub(super) fn terminal(&self, width: usize, lines: &mut Vec<Line<'static>>) {
        let rows = self.render(
            Local::now().date_naive(),
            terminal_weeks(width),
            false,
            |calendar, _| calendar.terminal_rows(width),
            |reason| super::wrap(reason, width.max(1)).into_iter().map(Line::raw).collect(),
        );
        if let Some(rows) = rows {
            lines.push(Line::raw(""));
            lines.extend(rows);
        }
    }
}
