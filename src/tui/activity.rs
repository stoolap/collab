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

//! The Spend calendar. Both front ends share dates, counts and color levels.

use std::cell::RefCell;
use std::collections::BTreeMap;

use chrono::{Datelike, Days, Local, NaiveDate};
use tern_sdk::ui::{self, Node};

use super::tsp::{Msg, screen_role};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

const WEEKS: usize = 53;
/// The grid of a full-width Spend panel in Tern: the panel is 720 px at
/// most, 684 inside; the row labels take 22 px of it.
const FULL_GRID: u32 = 662;
/// A middle cell's 11 px and its 3 px gap; the last week has no gap.
const MD_STEP: u32 = 14;
/// Tern draws the grid 84 px narrower than its window, and the pane's
/// columns, at 8 px, reach to within 7 px of the window: 78 px keeps the
/// grid inside the panel at every width. Tern's reported cell size is in
/// device pixels, with no scale to turn it into CSS pixels.
const GRID_INSET: u32 = 78;
const WEEKDAYS: [&str; 7] = ["M", "", "W", "", "F", "", ""];
const METRIC: &str = "Recorded member turns per local day";
const LOADING: &str = "Loading activity history…";
const UNAVAILABLE: &str = "Could not read activity history. Reopen Usage to retry.";

type Counts = BTreeMap<NaiveDate, u64>;

#[derive(Default)]
pub(super) struct Activity(RefCell<History>);

#[derive(Default)]
enum History {
    #[default]
    Pending,
    Loading,
    Unavailable(&'static str),
    Ready {
        counts: Counts,
        cache: [Option<Box<Calendar>>; 2],
    },
}

struct Calendar {
    first: NaiveDate,
    today: NaiveDate,
    weeks: usize,
    cells: [[Option<u8>; WEEKS]; 7],
    active: usize,
    longest: usize,
    node: Option<Node<Msg>>,
}

fn first_day(today: NaiveDate, weeks: usize) -> NaiveDate {
    today - Days::new((weeks as u64 - 1) * 7 + u64::from(today.weekday().num_days_from_monday()))
}

impl Activity {
    pub(super) fn request_history(&mut self) {
        if !matches!(self.0.get_mut(), History::Ready { .. }) {
            *self.0.get_mut() = History::Loading;
        }
    }

    pub(super) fn load(&mut self, store: &crate::store::Session) {
        if !matches!(self.0.get_mut(), History::Loading) {
            return;
        }
        let today = Local::now().date_naive();
        *self.0.get_mut() = match store.activity_days(first_day(today, WEEKS), today, &Local) {
            Ok(counts) => History::Ready { counts, cache: [None, None] },
            Err(e) => {
                crate::log!("Could not read Usage activity: {e}");
                History::Unavailable(UNAVAILABLE)
            }
        };
    }

    pub(super) fn record(&mut self, day: NaiveDate) {
        if let History::Ready { counts, cache } = self.0.get_mut() {
            *counts.entry(day).or_default() += 1;
            let first = first_day(day, WEEKS);
            while counts.first_key_value().is_some_and(|(&date, _)| date < first) {
                counts.pop_first();
            }
            *cache = [None, None];
        }
    }

    fn render<T>(
        &self,
        today: NaiveDate,
        weeks: usize,
        browser: bool,
        draw: impl FnOnce(&mut Calendar, &Counts) -> T,
        unavailable: impl FnOnce(&str) -> T,
    ) -> Option<T> {
        match &mut *self.0.borrow_mut() {
            History::Pending => None,
            History::Loading => Some(unavailable(LOADING)),
            History::Unavailable(reason) => Some(unavailable(reason)),
            History::Ready { counts, cache } => {
                let cache = &mut cache[usize::from(browser)];
                if cache.as_ref().is_none_or(|c| c.today != today || c.weeks != weeks) {
                    let first = first_day(today, WEEKS);
                    counts.retain(|&day, _| day >= first);
                    *cache = Some(Box::new(Calendar::new(today, weeks, counts)));
                }
                cache.as_mut().map(|c| draw(c, counts))
            }
        }
    }

    pub(super) fn tern(&self, cols: u32, browser: bool, cell_width: Option<f64>) -> Option<Node<Msg>> {
        self.render(
            Local::now().date_naive(),
            if browser { web_weeks(cols, cell_width) } else { tern_weeks(cols) },
            browser,
            |calendar, counts| {
                if let Some(node) = &calendar.node {
                    return node.clone();
                }
                let node = calendar.tern_node(counts, browser);
                calendar.node = Some(node.clone());
                node
            },
            |reason| ui::text(reason.to_owned()).key("activity-calendar").into(),
        )
    }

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

    pub(super) fn from_counts(counts: Counts) -> Self {
        Self(RefCell::new(History::Ready { counts, cache: [None, None] }))
    }
}

/// The weeks of Tern's middle cells that fit a pane `cols` wide, inside a
/// panel of at most 720 px.
fn tern_weeks(cols: u32) -> usize {
    let grid = if cols == 0 { FULL_GRID } else { cols.saturating_mul(8).saturating_sub(GRID_INSET).min(FULL_GRID) };
    ((grid + 3) / MD_STEP).clamp(1, WEEKS as u32) as usize
}

fn web_weeks(cols: u32, cell_width: Option<f64>) -> usize {
    if cols == 0 {
        return WEEKS;
    }
    let cell_width = cell_width.filter(|w| w.is_finite() && *w > 0.0).unwrap_or(8.0);
    // Allow room for the overlay margins, body and card insets, and weekday labels.
    // CSS uses the actual card width to size the cells.
    let window = (f64::from(cols) * cell_width).min(1000.0) as u32;
    (window.saturating_sub(104) / MD_STEP).clamp(1, WEEKS as u32) as usize
}

/// The weeks that fit a terminal panel `width` columns wide, two columns a
/// day after the weekday labels.
fn terminal_weeks(width: usize) -> usize {
    (width.saturating_sub(2) / 2).clamp(1, WEEKS)
}

impl Calendar {
    fn new(today: NaiveDate, weeks: usize, counts: &Counts) -> Self {
        let first = first_day(today, weeks);
        let max = counts.range(first..=today).map(|(_, &n)| n).max().unwrap_or(0);
        let (mut active, mut streak, mut longest) = (0, 0, 0);
        let mut cells = [[None; WEEKS]; 7];
        for offset in 0..=(today - first).num_days() as usize {
            let date = first + Days::new(offset as u64);
            let count = counts.get(&date).copied().unwrap_or(0);
            cells[offset % 7][offset / 7] = Some(if count == 0 {
                streak = 0;
                0
            } else {
                active += 1;
                streak += 1;
                longest = longest.max(streak);
                // Match OMP's levels: a busy day does not hide quieter days.
                ((count as f64 / max as f64).sqrt() * 4.0).ceil() as u8
            });
        }
        Self { first, today, weeks, cells, active, longest, node: None }
    }

    fn dates(&self) -> String {
        format!("{} – {}", self.first.format("%-d %b %Y"), self.today.format("%-d %b %Y"))
    }

    fn summary(&self) -> String {
        let days = |n| if n == 1 { "day" } else { "days" };
        format!("{} active {} · longest streak {} {}", self.active, days(self.active), self.longest, days(self.longest))
    }

    fn months(&self) -> impl Iterator<Item = (usize, String)> + '_ {
        let mut month = 0;
        (0..self.weeks).filter_map(move |week| {
            let date = self.first + Days::new(week as u64 * 7);
            let changed = month != date.month();
            month = date.month();
            changed.then(|| (week, date.format("%b").to_string()))
        })
    }

    fn tern_node(&self, counts: &Counts, browser: bool) -> Node<Msg> {
        let months: Vec<_> = self.months().collect();
        let cols: Vec<_> = months
            .iter()
            .enumerate()
            .filter(|&(i, (week, _))| months.get(i + 1).is_none_or(|(next, _)| next - week > 2))
            .map(|(_, (week, label))| ui::ChartCol { at: *week as u32, label: label.clone() })
            .collect();
        let tips: Vec<Vec<_>> = self
            .cells
            .iter()
            .enumerate()
            .map(|(day, row)| {
                row[..self.weeks]
                    .iter()
                    .enumerate()
                    .map(|(week, cell)| {
                        (*cell).map(|_| {
                            let date = self.first + Days::new((week * 7 + day) as u64);
                            let count = counts.get(&date).copied().unwrap_or(0);
                            format!("{} · {count} {}", date.format("%-d %b"), if count == 1 { "turn" } else { "turns" })
                        })
                    })
                    .collect()
            })
            .collect();
        let levels: Vec<Vec<_>> = self.cells.iter().map(|row| row[..self.weeks].iter().map(|n| n.map(|v| f64::from(v) / 4.0)).collect()).collect();
        let chart = ui::chart(ui::ChartKind::Heatmap)
            .key("calendar")
            .size(ui::Size::Md)
            .rows(WEEKDAYS.map(str::to_owned).to_vec())
            .cols(cols)
            .cells(levels)
            .tips(tips)
            .summary(METRIC);
        let section = ui::col()
            .key("activity-calendar")
            .gap("sm")
            .child(
                ui::row()
                    .role(screen_role!(browser, "usage.section"))
                    .gap("sm")
                    .align("center")
                    .child(ui::text("Activity").role(screen_role!(browser, "usage.section.title")))
                    .child(ui::spacer().grow(1.0))
                    .child(ui::text(self.dates()).role(screen_role!(browser, "usage.section.meta"))),
            )
            .child(chart);
        let legend =
            ui::chart(ui::ChartKind::Heatmap).key("scale").size(ui::Size::Md).cells(vec![vec![Some(0.0), Some(0.25), Some(0.5), Some(0.75), Some(1.0)]]);
        let scale =
            ui::row().role(screen_role!(browser, "usage.legend")).gap("sm").align("center").child(ui::text("Less")).child(legend).child(ui::text("More"));
        let footer = ui::row().role(screen_role!(browser, "usage.activity.foot")).gap("sm").align("center").child(ui::text(self.summary()));
        // the scale goes beside the summary only in a full-width panel
        if self.weeks < tern_weeks(0) {
            section.child(footer).child(scale).into()
        } else {
            section.child(footer.child(ui::spacer().grow(1.0)).child(scale)).into()
        }
    }

    fn terminal_rows(&self, width: usize) -> Vec<Line<'static>> {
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

fn glyph(level: u8) -> char {
    ['·', '░', '▒', '▓', '█'][usize::from(level)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn activity_cache_keeps_the_role_vocabulary_of_each_screen() {
        let activity = Activity::from_counts(Counts::new());
        for browser in [true, false, true, false] {
            let node = activity.tern(0, browser, None).unwrap();
            assert_eq!(node.child_nodes()[0].props()["role"], screen_role!(browser, "usage.section"));
        }
    }

    #[test]
    fn activity_calendar_counts_streaks_and_distinguishes_future_days() {
        let today = date(16); // Wednesday
        let empty = Calendar::new(today, WEEKS, &Counts::new());
        assert_eq!(empty.summary(), "0 active days · longest streak 0 days");
        assert_eq!([empty.cells[0][52], empty.cells[2][52], empty.cells[3][52]], [Some(0), Some(0), None]);
        let counts = Counts::from([(date(7), 3), (date(10), 1), (date(14), 494), (date(15), 31), (date(16), 8), (date(17), 8_000)]);
        let c = Calendar::new(today, WEEKS, &counts);
        assert_eq!([c.cells[0][52], c.cells[1][52], c.cells[2][52], c.cells[3][52]], [Some(4), Some(2), Some(1), None]);
        assert_eq!(c.summary(), "5 active days · longest streak 3 days");
        let node = c.tern_node(&counts, false);
        let head = &node.child_nodes()[0];
        let footer = &node.child_nodes()[2];
        assert_eq!(head.props()["role"], "omp.usage.section");
        assert_eq!(footer.props()["role"], "omp.usage.activity.foot");
        assert_eq!(footer.child_nodes()[2].props()["role"], "omp.usage.legend");
        let chart = &node.child_nodes()[1];
        assert_eq!(chart.props()["rows"], serde_json::json!(["M", "", "W", "", "F", "", ""]));
        assert_eq!(chart.props()["cells"][1][52], 0.5);
        assert_eq!(chart.props()["tips"][0][52], "14 Dec · 494 turns");
        assert!(chart.props()["tips"][3][52].is_null());
        let one_week = Calendar::new(today, 1, &counts);
        let phone = one_week.tern_node(&counts, false);
        let chart = &phone.child_nodes()[1];
        assert_eq!(chart.props()["tips"][0], serde_json::json!(["14 Dec · 494 turns"]));
        assert_eq!(one_week.summary(), "3 active days · longest streak 3 days");
        assert_eq!(one_week.dates(), "14 Dec 2026 – 16 Dec 2026");
        let wide = Calendar::new(today, terminal_weeks(80), &counts).terminal_rows(80);
        let narrow = Calendar::new(today, terminal_weeks(25), &counts).terminal_rows(25);
        assert!(wide.iter().any(|line| line.width() == 80));
        assert!(narrow.iter().all(|line| line.width() <= 25));
        let monday = |rows: Vec<Line<'static>>| rows.into_iter().map(|line| line.to_string()).find(|row| row.starts_with("M ")).unwrap();
        assert!(monday(wide).ends_with(&monday(narrow)[2..]));
    }

    #[test]
    fn activity_calendar_fills_a_full_width_panel() {
        // Tern: the same middle cells at every width, as many weeks as the
        // panel holds; a full 720 px panel holds 47 and leaves under a week
        let full = tern_weeks(0);
        assert_eq!(full, 47);
        let drawn = |weeks: usize| weeks as u32 * MD_STEP - 3;
        assert!(drawn(full) <= FULL_GRID && FULL_GRID - drawn(full) < MD_STEP);
        assert_eq!([tern_weeks(93), tern_weeks(176), tern_weeks(92)], [full; 3]);
        // as measured in Tern: a 390 px phone has 47 columns and a 306 px
        // grid, a 700 px window 86 columns and a 616 px grid
        assert_eq!([tern_weeks(47), tern_weeks(86)], [21, 43]);
        assert!(drawn(21) <= 306 && drawn(43) <= 616);
        // the grid is at least 77 px narrower than the columns: never wider;
        // a wider pane never shows fewer weeks
        for cols in 12..=200 {
            assert!(drawn(tern_weeks(cols)) <= (cols * 8 - 77).min(FULL_GRID), "{cols}");
            assert!(tern_weeks(cols) >= tern_weeks(cols - 1), "{cols}");
        }
        assert_eq!(tern_weeks(5), 1);
        let today = date(16);
        let counts = Counts::from([(date(14), 5), (first_day(today, full), 2), (first_day(today, WEEKS), 9)]);
        let wide = Calendar::new(today, full, &counts);
        let node = wide.tern_node(&counts, false);
        let chart = &node.child_nodes()[1];
        assert_eq!(chart.props()["size"], "md");
        assert_eq!(chart.props()["cells"][0].as_array().unwrap().len(), full);
        // the dates and the summary tell only the weeks drawn
        assert_eq!(wide.dates(), "26 Jan 2026 – 16 Dec 2026");
        assert_eq!(wide.summary(), "2 active days · longest streak 1 day");
        // the scale's sample in the same cells, beside the summary
        let footer = &node.child_nodes()[2];
        assert_eq!(footer.child_nodes()[2].child_nodes()[1].props()["size"], "md");
        // a phone: the same cells, the scale under the summary
        let phone = Calendar::new(today, 22, &counts).tern_node(&counts, false);
        assert_eq!(phone.child_nodes()[1].props()["size"], "md");
        assert_eq!(phone.child_nodes()[3].child_nodes()[1].props()["size"], "md");

        // the terminal: two columns a day at every width, the weeks that fit
        assert_eq!([terminal_weeks(140), terminal_weeks(108), terminal_weeks(80), terminal_weeks(3)], [WEEKS, WEEKS, 39, 1]);
        for width in [140, 80, 40] {
            let c = Calendar::new(today, terminal_weeks(width), &counts);
            let rows: Vec<String> = c.terminal_rows(width).into_iter().map(|l| l.to_string()).collect();
            let monday = rows.iter().find(|r| r.starts_with("M ")).unwrap();
            let cells: Vec<char> = monday.chars().skip(2).collect();
            assert_eq!(cells.len(), 2 * c.weeks);
            assert!(cells.chunks(2).all(|pair| pair[0] == pair[1]));
            assert!(rows.iter().all(|r| r.chars().count() <= width));
            // each month's name over its first week
            let first = c.months().nth(1).unwrap();
            let line = rows.iter().find(|r| r.contains(&first.1)).unwrap();
            assert_eq!(line[..line.find(&first.1).unwrap()].chars().count() - 2, first.0 * 2);
        }
    }

    #[test]
    fn web_activity_uses_its_visible_range_and_keeps_the_tern_cache() {
        let today = date(16);
        let old = first_day(today, WEEKS);
        let activity = Activity::from_counts(Counts::from([(old, 10_000), (old.succ_opt().unwrap(), 1), (today, 1)]));
        assert_eq!(web_weeks(180, Some(7.8)), 53);
        assert_eq!(web_weeks(98, Some(7.8)), 47);
        assert_eq!(web_weeks(50, Some(7.8)), 20);
        assert_eq!(web_weeks(48, None), 20);
        let draw = |weeks, browser| activity.render(today, weeks, browser, |c, _| (c.dates(), c.summary(), c.cells[2][weeks - 1]), |_| unreachable!()).unwrap();
        let wide = draw(web_weeks(180, Some(7.8)), true);
        assert_eq!(wide, ("15 Dec 2025 – 16 Dec 2026".into(), "3 active days · longest streak 2 days".into(), Some(1)));
        let _ = draw(tern_weeks(93), false);
        let narrow = draw(web_weeks(50, Some(7.8)), true);
        assert_eq!(narrow, ("3 Aug 2026 – 16 Dec 2026".into(), "1 active day · longest streak 1 day".into(), Some(4)));
        let history = activity.0.borrow();
        let History::Ready { cache, .. } = &*history else { unreachable!() };
        assert_eq!(cache[0].as_ref().unwrap().weeks, 47);
        assert_eq!(cache[1].as_ref().unwrap().weeks, 20);
    }

    #[test]
    fn activity_calendar_rolls_at_midnight_without_a_turn() {
        let sunday = date(20);
        let oldest = first_day(sunday, WEEKS);
        let activity = Activity::from_counts(Counts::from([(oldest, 10_000), (sunday, 1)]));
        let before = activity.render(sunday, WEEKS, false, |c, _| (c.cells[6][52], c.active), |_| unreachable!());
        assert_eq!(before, Some((Some(1), 2)));
        let narrow = activity.render(sunday, 1, false, |c, _| (c.cells[6][0], c.active), |_| unreachable!());
        assert_eq!(narrow, Some((Some(4), 1)));
        let wide = activity.render(sunday, WEEKS, false, |c, _| (c.cells[6][52], c.active), |_| unreachable!());
        assert_eq!(wide, before);
        let after =
            activity.render(date(21), WEEKS, false, |c, counts| (c.cells[6][51], c.cells[0][52], c.active, counts.contains_key(&oldest)), |_| unreachable!());
        assert_eq!(after, Some((Some(4), Some(0), 1, false)));
    }

    #[test]
    fn activity_updates_after_recording_and_reads_history_only_once() {
        let mut app = super::super::App::offline(&["alice"]);
        let today = Local::now().date_naive();
        // This turn precedes the first Spend opening; the initial query finds it.
        app.keep_turn(0, None, 0.0);
        app.open_spend();
        let recorded = |app: &super::super::App| app.spend.activity.render(today, WEEKS, false, |_, counts| counts.get(&today).copied(), |_| None).flatten();
        assert_eq!(recorded(&app), Some(1));
        app.keep_turn(0, None, 0.0);
        assert_eq!(recorded(&app), Some(2));
        // Write through Store only: this would appear if reopening ran the query again.
        app.hub.write(|s| s.add_turn("bob", 0.0, 0.0, 0, [0; 4], None, None, None, false)).unwrap();
        app.panel = None;
        app.open_spend();
        assert_eq!(recorded(&app), Some(2));
    }

    #[test]
    fn activity_retries_a_busy_store_once_it_is_free_without_closing_spend() {
        let mut app = super::super::App::offline(&["alice"]);
        app.hub.write(|s| s.add_recap(0.25, [1, 10, 0, 2], Some(true), Some("claude"))).unwrap();
        let hub = app.hub.clone();
        std::thread::scope(|scope| {
            let (held, waiting) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                hub.write(|_| {
                    held.send(()).unwrap();
                    released.recv_timeout(std::time::Duration::from_secs(2)).ok();
                })
            });
            waiting.recv().unwrap();
            app.open_spend();
            assert!(!app.tick_spend_history());
            release.send(()).expect("Spend must open before the store lock is released");
        });
        let draw = |app: &super::super::App| app.spend.activity.tern(0, false, None).unwrap();
        assert!(draw(&app).to_json().to_string().contains(LOADING));
        let mut lines = Vec::new();
        app.spend.activity.terminal(80, &mut lines);
        assert!(lines.iter().any(|line| line.to_string() == LOADING));
        assert_eq!(app.spend.recaps, 0.0);
        assert!(app.tick_spend_history());
        assert_eq!(app.spend.recaps, 0.25);
        assert_eq!(draw(&app).child_nodes()[1].kind(), "chart");
        assert!(!app.tick_spend_history());
        assert!(matches!(app.panel, Some((super::super::Panel::Spend, 0))));
    }

    #[test]
    fn activity_reports_a_query_error_and_waits_for_a_reopen() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = crate::store::Session::new(db.clone()).unwrap();
        db.execute("DROP TABLE turns", ()).unwrap();
        let mut activity = Activity::default();
        activity.request_history();
        activity.load(&store);
        assert!(activity.tern(0, false, None).unwrap().to_json().to_string().contains(UNAVAILABLE));
        crate::store::init_schema(&db).unwrap();
        activity.load(&store);
        assert!(activity.tern(0, false, None).unwrap().to_json().to_string().contains(UNAVAILABLE));
        activity.request_history();
        activity.load(&store);
        assert_eq!(activity.tern(0, false, None).unwrap().child_nodes()[1].kind(), "chart");
    }
}
