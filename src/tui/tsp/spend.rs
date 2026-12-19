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

//! Spend in Tern: the costs, their charts and the activity calendar.

use super::*;

// A member keeps its color when another's line is hidden.
const CONTEXT_COLORS: [&str; 10] =
    ["accent", "syntaxNumber", "warning", "success", "info", "error", "syntaxString", "syntaxType", "syntaxKeyword", "syntaxFunction"];
const WEB_CONTEXT_COLORS: [&str; 10] = ["chart-1", "chart-2", "chart-3", "chart-4", "chart-5", "chart-6", "chart-7", "chart-8", "chart-9", "chart-10"];

/// Reuse the built members menu and plot when traffic elsewhere redraws Spend.
pub(in crate::tui) struct ContextChart {
    members: Vec<(usize, String, Vec<u64>, bool)>,
    picked: Vec<usize>,
    open: bool,
    menu: Node<Msg>,
    plot: Node<Msg>,
}

impl ContextChart {
    fn matches<'a>(&'a self, picked: &[usize], histories: impl Iterator<Item = (usize, &'a Agent)>) -> bool {
        self.picked == picked && self.members.iter().map(|(i, name, values, auto)| (*i, name.as_str(), values.as_slice(), *auto)).eq(histories.map(context_key))
    }
}

fn context_key((i, a): (usize, &Agent)) -> (usize, &str, &[u64], bool) {
    (i, &a.name, &a.contexts, a.harness.features().auto_compact)
}

impl App {
    /// Each merge's group cost and each task's cost, in task order.
    pub(in crate::tui) fn costs(&self) -> (Vec<f64>, Vec<f64>) {
        // a metric's last value per task, in task order
        // none of $0: no turn costs nothing, so it is a cost never counted,
        // as before 359 every one was
        self.hub
            .measured(|all| {
                // one pass over them: there can be 100k
                let (mut merges, mut tasks) = (Vec::new(), Vec::new());
                for m in all.iter().filter(|m| m.last > 0.0) {
                    match m.name.as_str() {
                        "group cost" => merges.push(m.last),
                        "cost" => tasks.push(m.last),
                        _ => {}
                    }
                }
                (merges, tasks)
            })
            .unwrap_or_default()
    }

    /// The Spend sheet, as omp's /usage has it: the group's spend, the mean
    /// cost of a merge and of a task as tiles; each merge's group cost in
    /// task order as a line, a saving's before and after; a row per member.
    pub(super) fn spend(&self) -> Vec<Node<Msg>> {
        let (merges, tasks) = self.costs();
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).collect();
        let stat = |label: &str, value: String, sub: String| ui::StatItem::new(label.to_owned(), value).sub(sub);
        // short words: the sheet's tiles are narrow
        let mut stats = Vec::new();
        let usage = self.group_usage(members.iter().copied());
        if let Some(usd) = usage.usd {
            stats.push(stat("Reported USD", format!("${usd:.2}"), "from reports".to_owned()));
        }
        if let Some(tokens) = usage.tokens {
            stats.push(stat("Recorded tokens", super::super::short_count(tokens), "input + output".to_owned()));
        }
        if usage.unmeasured > 0 {
            stats.push(stat("Unmeasured", usage.unmeasured.to_string(), "members".to_owned()));
        }
        if !merges.is_empty() {
            stats.push(stat("USD per merge", format!("${:.2}", mean(&merges)), format!("mean of {}", merges.len())));
        }
        if !tasks.is_empty() {
            stats.push(stat("USD per task", format!("${:.2}", mean(&tasks)), format!("mean of {}", tasks.len())));
        }
        let mut rows: Vec<Node<Msg>> = Vec::new();
        if !stats.is_empty() {
            rows.push(ui::stats(stats).key("stats").into());
        }
        if usage.usd.is_some() || !merges.is_empty() || !tasks.is_empty() || self.days.iter().any(|&(_, n)| n > 0.0) {
            rows.push(ui::text(ui::span(super::super::REPORTED_USD_SCOPE).style(ui::Token::Dim)).key("usage-scope").into());
        }
        // a section per provider under its heading, of the login used now;
        // one with nothing to show has none
        for (company, section) in self.spend_sections(&members) {
            if section.is_empty() {
                continue;
            }
            let children = section.into_iter().map(|line| -> Node<Msg> {
                match line {
                    super::super::SpendLine::Text { key, text, warn, .. } => {
                        let text = if key == "quota-status" { self.surface.web_clock_suffix(text) } else { text };
                        let span = if warn { ui::span(text).style(ui::Token::Warning) } else { ui::span(text) };
                        ui::text(span).key(key).into()
                    }
                    // the account's usage limits, as the last call or query left
                    // them: a bar each, warning past 75% and bad past 90%;
                    // faded once its reset has passed, as its share is old
                    super::super::SpendLine::Limit { key, window, used, resets } => {
                        let mut caption = format!("{window} limit · {:.0}%", used * 100.0);
                        let stale = super::super::limit_reset(&mut caption, resets, self.surface.hour12);
                        let bar = ui::meter().value(used).thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) }).style(ui::MeterStyle::Bar);
                        let row = ui::col().key(key.to_owned()).child(ui::text(caption)).child(bar);
                        if stale { row.role("collab.stale").into() } else { row.into() }
                    }
                }
            });
            let heading: Node<Msg> = ui::text(company).key("heading").role(screen_role!(self.surface.browser, "usage.stat.label")).into();
            rows.push(ui::col().key(format!("limits-{company}")).gap("sm").child(heading).children(children).into());
        }
        if merges.len() > 1 {
            // in task order, the last MERGE_POINTS, as the terminal's line
            // has the last that fit: each point is a node a frame; an old
            // task merged late is left out with the rest
            let shown = &merges[merges.len().saturating_sub(MERGE_POINTS)..];
            let points: Vec<_> = shown.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
            let last = if shown.len() < merges.len() { format!(", the {} highest-numbered tasks", shown.len()) } else { String::new() };
            let summary = format!("Reported USD per merge{last} · ${:.2} → ${:.2}", shown[0], shown[shown.len() - 1]);
            rows.push(ui::chart(ui::ChartKind::Line).series(points).summary(summary).unit("$").last(true).key("merges").into());
        }
        // what the group spent each day, from the turns kept, so it outlives
        // a restart
        let days = &self.days;
        if days.iter().any(|&(_, d)| d > 0.0) {
            let bars: Vec<_> = days
                .iter()
                .map(|&(day, value)| ui::Point { value, title: Some(format!("{}: ${value:.2}", day.format("%b %-d"))), ..ui::Point::default() })
                .collect();
            // read at a turn's end: past midnight with none since, its last
            // day is yesterday
            let (last, spent) = days[days.len() - 1];
            let when = if last == chrono::Local::now().date_naive() { "today".to_owned() } else { last.format("%b %-d").to_string() };
            let summary = format!("Reported USD by day · {when} ${spent:.2}");
            rows.push(ui::chart(ui::ChartKind::Bars).series(bars).summary(summary).key("days").into());
        }
        self.context_chart(&mut rows);
        rows.extend(self.spend.activity.tern(self.surface.cols, self.surface.browser));
        let listed = self.spend_members();
        let targets: Vec<_> = listed.iter().map(|&(i, a)| (i, a.name.clone())).collect();
        let mut list = ui::list().key("members").on_select(move |id| {
            id.rsplit('.')
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| targets.iter().find(|(i, _)| *i == n))
                .map_or(Msg::Ignore, |(_, name)| Msg::SpendMember(name.clone(), false))
        });
        for (i, a) in listed {
            let shown = self.spend_detail == Some(i);
            let label = format!("@{}", a.name);
            let has_tokens = super::super::spend_detail_available(a);
            let mark = if shown {
                " ▾"
            } else if has_tokens {
                " ▸"
            } else {
                ""
            };
            let route = self.spend_member_value(a);
            let route = if self.uses_api(a) { format!("OpenAI API estimate · {route}") } else { route };
            let context = format!("· {}{mark} · {route}", super::super::spend_context(a));
            list = list.child(ui::item(label).key(i).detail(context).value(self.usage_detail(a)));
            if let Some(text) = super::super::spend_tokens(a, shown) {
                list = list.child(ui::item(text).key("counts").disabled(true));
            }
        }
        rows.push(list.into());
        if let Some((label, url)) = self.spend_plan_link(&members) {
            rows.push(ui::text(ui::span(label).href(url)).key("manage-usage").into());
        }
        rows
    }

    fn context_chart(&self, rows: &mut Vec<Node<Msg>>) {
        let web = self.surface.browser;
        let mut histories = self.context_series().peekable();
        let mut cache = self.spend.context_chart[usize::from(web)].borrow_mut();
        if histories.peek().is_none() {
            *cache = None;
            return;
        }
        let picked = self.context_selection();
        let open = !web && self.spend.context_menu;
        if let Some(cached) = cache.as_ref().filter(|c| c.open == open && c.matches(picked, self.context_series())) {
            rows.extend([cached.menu.clone(), cached.plot.clone()]);
            return;
        }
        // tern's legend names the lines; Members opens a row of tern's
        // checkboxes over the chart that picks whose are drawn, none checked
        // drawing all
        let mut boxes = ui::row().key("context-members").gap(ui::Gap::Md).wrap(true);
        let mut legend =
            web.then(|| ui::html::div().key("context-legend").role("collab.view.context-legend").attr("role", "group").aria("Members in the chart"));
        let mut charted = Vec::new();
        let mut series = Vec::new();
        for (slot, (i, a)) in histories.enumerate() {
            let color = if web { WEB_CONTEXT_COLORS[slot % WEB_CONTEXT_COLORS.len()] } else { CONTEXT_COLORS[i % CONTEXT_COLORS.len()] };
            let selected = picked.contains(&i);
            let label = format!("@{}", a.name);
            if let Some(chips) = legend.take() {
                let verb = if picked.is_empty() {
                    "Show only"
                } else if selected {
                    "Remove"
                } else {
                    "Add"
                };
                let title = format!("{verb} {label}");
                legend = Some(
                    chips.child(
                        ui::html::button(label.as_str())
                            .key(i.to_string())
                            .attr("aria-pressed", selected)
                            .attr("data-context-color", color)
                            .title(title)
                            .on_click(Msg::SpendMember(a.name.clone(), true)),
                    ),
                );
            } else if open {
                let name = a.name.clone();
                let check = ui::html::checkbox("member", i.to_string()).checked(selected).on_change(move |_| Msg::SpendMember(name.clone(), true));
                boxes = boxes.child(ui::html::label().key(i.to_string()).child(check).child(ui::html::span(label.as_str())));
            }
            if picked.is_empty() || selected {
                charted.push(a);
                series.push(ui::Series::new(a.contexts.iter().map(|&c| Some((c / 1000) as f64)).collect::<Vec<_>>()).label(label).token(color));
            }
        }
        let (summary, marked) = super::super::contexts_summary(&charted);
        let summary = if web {
            let noun = if charted.len() == 1 { "member" } else { "members" };
            format!("{} {noun} · {summary}", charted.len())
        } else {
            summary
        };
        let mut chart = ui::chart(ui::ChartKind::Line).multi_series(series).unit("K").key("contexts").role("collab.context-chart");
        if marked {
            chart = chart.marks(vec![ui::ChartMark {
                value: (super::super::COMPACT_AT / 1000) as f64,
                title: Some("compacted past this after a merge".into()),
                ..ui::ChartMark::default()
            }]);
        }
        let menu = if let Some(legend) = legend {
            legend.attr("data-filtered", !picked.is_empty()).into()
        } else {
            // The button names how many are picked even when the menu is closed.
            let label = if picked.is_empty() { "Members".to_owned() } else { format!("Members · {}", charted.len()) };
            let members = ui::button(label).key("members").icon("users").on_click(Msg::SpendMembers(!open));
            let mut menu = ui::col().key("context-menu").gap(ui::Gap::Sm).align(ui::Align::Start).child(members);
            if open {
                menu = menu.child(boxes);
            }
            menu.into()
        };
        let (menu, plot): (Node<Msg>, Node<Msg>) = (menu, chart.summary(summary).into());
        *cache = Some(ContextChart {
            members: self.context_series().map(context_key).map(|(i, name, v, auto)| (i, name.to_owned(), v.to_vec(), auto)).collect(),
            picked: picked.to_vec(),
            open,
            menu: menu.clone(),
            plot: plot.clone(),
        });
        rows.extend([menu, plot]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternating_surfaces_reuse_their_context_chart_nodes() {
        let mut app = App::offline(&["cedar"]);
        app.agents[0].contexts.extend([25_000, 30_000]);
        let render = |app: &mut App, browser: bool| {
            app.surface.browser = browser;
            let mut rows = Vec::new();
            app.context_chart(&mut rows);
            let key = if browser { "context-legend" } else { "context-menu" };
            assert_eq!(rows[0].props().get("key").and_then(|v| v.as_str()), Some(key));
            app.spend.context_chart[usize::from(browser)].borrow().as_ref().unwrap().members.as_ptr()
        };
        let tern = render(&mut app, false);
        let web = render(&mut app, true);
        app.input.set("Unrelated draft".into());
        assert_eq!(render(&mut app, false), tern);
        assert_eq!(render(&mut app, true), web);
        app.agents[0].contexts.push(35_000);
        assert_ne!(render(&mut app, false), tern);
        assert_ne!(render(&mut app, true), web);
    }
}
