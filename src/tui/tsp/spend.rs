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

//! Spend in tern: the costs, their charts and the activity map.

use super::*;

impl App {
    /// Each merge's group cost and each task's cost, in task order.
    pub(in crate::tui) fn costs(&self) -> (Vec<f64>, Vec<f64>) {
        // a metric's last value per task, in task order
        // none of $0: no turn costs nothing, so it is a cost never counted,
        // as before 359 every one was
        self.hub
            .measured(|all| {
                // one pass over them: there can be 100k (task 1002)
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
        let stat = |key: &str, label: &str, value: String, sub: String| -> Node<Msg> {
            ui::col()
                .key(key.to_owned())
                .role("omp.usage.stat")
                .child(ui::text(label.to_owned()).key("label").role("omp.usage.stat.label"))
                .child(ui::text(value).key("value").role("omp.usage.stat.value"))
                .child(ui::text(sub).key("sub").role("omp.usage.stat.sub"))
                .into()
        };
        // short words: the sheet's tiles are narrow
        let mut stats = vec![stat("total", "Spent", format!("${:.2}", members.iter().map(|a| a.cost()).sum::<f64>()), "in all".to_owned())];
        if !merges.is_empty() {
            stats.push(stat("merge", "Merge", format!("${:.2}", mean(&merges)), format!("mean of {}", merges.len())));
        }
        if !tasks.is_empty() {
            stats.push(stat("task", "Task", format!("${:.2}", mean(&tasks)), format!("mean of {}", tasks.len())));
        }
        let mut rows: Vec<Node<Msg>> = vec![ui::row().key("stats").role("omp.usage.stats").children(stats).into()];
        let api_active = self.hub.api_spend.is_api();
        let plan_active = Self::spend_plan_active(&members, api_active);
        let total = self.hub.api_spend.group();
        let api_total = total.api;
        // a section per provider under its heading, OpenAI then Claude; one
        // with nothing to show has none (task 1100)
        let mut openai: Vec<Node<Msg>> = Vec::new();
        if plan_active {
            openai.push(ui::text(super::super::PLAN_USAGE).key("plan-usage").into());
        }
        if api_active || api_total.requests > 0 {
            openai.push(ui::text(format!("OpenAI API · {}", super::super::api_estimate(api_total))).key("api-usage").into());
            // the key's limits once, from the newest response
            if let Some((words, low)) = self.api_limits_line().filter(|_| api_active) {
                let span = if low { ui::span(words).style(ui::Token::Warning) } else { ui::span(words) };
                openai.push(ui::text(span).key("api-limits").into());
            }
            openai.push(ui::text(super::super::API_EXCLUSIONS).key("api-exclusions").into());
            if api_total.long_context {
                openai.push(ui::text(super::super::API_LONG_CONTEXT).key("api-long-context").into());
            }
        }
        let mut claude: Vec<Node<Msg>> = Vec::new();
        if let Some(line) = super::super::claude_api_line(&members) {
            claude.push(ui::text(line).key("claude-api").into());
        }
        let claude_unknown = super::super::claude_limits_unknown(&members);
        if claude_unknown {
            claude.push(ui::text(super::super::CLAUDE_NO_LIMITS).key("no-limits").into());
        }
        // the account's usage limits, as the last call left them: a bar
        // each, warning past 75% and bad past 90%
        for l in super::super::shown_limits(&self.limits) {
            let (provider, window) = super::super::limit_window(&l.name);
            let section = match provider {
                "OpenAI" if !api_active => &mut openai,
                "Claude" if !claude_unknown => &mut claude,
                _ => continue,
            };
            let caption = format!("{window} limit · {:.0}% · resets {}", l.used * 100.0, super::super::resets_at(l.resets));
            let bar = ui::meter().value(l.used).thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) }).style(ui::MeterStyle::Bar);
            section.push(ui::col().key(l.name.clone()).child(ui::text(caption)).child(bar).into());
        }
        for (company, children) in [("OpenAI", openai), ("Claude", claude)] {
            if !children.is_empty() {
                let heading: Node<Msg> = ui::text(company).key("heading").role("omp.usage.stat.label").into();
                rows.push(ui::col().key(format!("limits-{company}")).gap("sm").child(heading).children(children).into());
            }
        }
        if merges.len() > 1 {
            // in task order, the last MERGE_POINTS, as the terminal's line
            // has the last that fit: each point is a node a frame (task
            // 1002); an old task merged late is left out with the rest
            let shown = &merges[merges.len().saturating_sub(MERGE_POINTS)..];
            let points: Vec<_> = shown.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
            let last = if shown.len() < merges.len() { format!(", the {} highest-numbered tasks", shown.len()) } else { String::new() };
            let summary = format!("each merge's group cost{last}, ${:.2} → ${:.2}", shown[0], shown[shown.len() - 1]);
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
            let summary = format!("spent each day, the last {}; {when} ${spent:.2}", days.len());
            rows.push(ui::chart(ui::ChartKind::Bars).series(bars).summary(summary).key("days").into());
        }
        // each member's context at its turns' ends, in K: a compaction is a
        // drop, and the dashed line is where a merge compacts it
        if members.iter().any(|a| !a.contexts.is_empty()) {
            let lines: Vec<_> = members
                .iter()
                .filter(|a| !a.contexts.is_empty())
                .map(|a| ui::Series::new(a.contexts.iter().map(|&c| Some((c / 1000) as f64)).collect::<Vec<_>>()).label(format!("@{}", a.name)))
                .collect();
            let at = ui::ChartMark {
                value: (super::super::COMPACT_AT / 1000) as f64,
                title: Some("compacted past this after a merge".into()),
                ..ui::ChartMark::default()
            };
            rows.push(
                ui::chart(ui::ChartKind::Line)
                    .multi_series(lines)
                    .marks(vec![at])
                    .unit("K")
                    .summary(format!(
                        "context at each turn's end; a merge compacts past {}K, a turn with no task past {}K",
                        super::super::COMPACT_AT / 1000,
                        super::super::TURN_COMPACT_AT / 1000
                    ))
                    .key("contexts")
                    .into(),
            );
        }
        if let Some(map) = self.activity_map() {
            rows.push(map);
        }
        let mut list = ui::list().key("members").on_select(|id| Msg::SpendDetail(id.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX)));
        for (i, a) in self.spend_members() {
            let shown = self.spend_detail == Some(i);
            let label = format!("@{}", a.name);
            let mark = if shown {
                " ▾"
            } else if a.tokens[0] > 0 {
                " ▸"
            } else {
                ""
            };
            let context = format!("· {}{mark}", super::super::spend_context(a));
            list = list.child(ui::item(label).key(i).detail(context).value(self.spend_member_value(a)));
            if shown && let Some(text) = super::super::requests(a) {
                list = list.child(ui::item(text).key("counts").disabled(true));
            }
        }
        rows.push(list.into());
        if plan_active {
            rows.push(ui::text(ui::span(crate::harness::openai::MANAGE_USAGE_LABEL).href(crate::harness::openai::MANAGE_USAGE)).key("manage-usage").into());
        }
        rows
    }

    /// Who worked when: a row per member, a column per 10 minutes of the
    /// stream (its last 24, by its entries' times, so a quiet stretch with
    /// nothing in the stream has none), each cell shaded by the member's
    /// tool calls then. None before any member made one.
    fn activity_map(&self) -> Option<Node<Msg>> {
        let (slots, most) = self.activity_slots()?;
        let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed).collect();
        let cells: Vec<Vec<_>> = members.iter().map(|&i| slots.iter().map(|(_, c)| (c[i] > 0).then(|| c[i] as f64 / most as f64)).collect()).collect();
        let tips: Vec<Vec<_>> = members
            .iter()
            .map(|&i| {
                slots
                    .iter()
                    .map(|(s, c)| (c[i] > 0).then(|| format!("@{} {s}: {} call{}", self.agents[i].name, c[i], if c[i] == 1 { "" } else { "s" })))
                    .collect()
            })
            .collect();
        // a label each half hour, so they stay apart
        let cols: Vec<_> = slots.iter().enumerate().step_by(3).map(|(at, (s, _))| ui::ChartCol { at: at as u32, label: s.clone() }).collect();
        Some(
            ui::chart(ui::ChartKind::Heatmap)
                .rows(members.iter().map(|&i| format!("@{}", self.agents[i].name)).collect::<Vec<_>>())
                .cols(cols)
                .cells(cells)
                .tips(tips)
                .summary("tool calls per 10 minutes: who worked when")
                .key("activity")
                .role("collab.activity")
                .into(),
        )
    }

    /// The stream's last 24 slots of 10 minutes ("20:10"), by its entries'
    /// times, each with every member's tool calls in it, and the most calls
    /// in one; none before any member made one.
    pub(in crate::tui) fn activity_slots(&self) -> Option<(Slots, u32)> {
        const SLOTS: usize = 24;
        let mut slots: Slots = Vec::new();
        for e in &self.entries {
            let Some(hm) = e.at.get(..4) else { continue };
            let slot = format!("{hm}0");
            if slots.last().is_none_or(|(s, _)| *s != slot) {
                slots.push((slot, vec![0; self.agents.len()]));
            }
            if let (Kind::Tool(_), Some(i), Some((_, calls))) = (e.kind, e.agent, slots.last_mut()) {
                calls[i] += 1;
            }
        }
        let slots = slots.split_off(slots.len().saturating_sub(SLOTS));
        let most = slots.iter().flat_map(|(_, c)| c.iter().copied()).max().filter(|&m| m > 0)?;
        Some((slots, most))
    }
}
