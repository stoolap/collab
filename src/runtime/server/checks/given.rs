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

//! The evidence given with a done: the shot, the measurements and the runs
//! that meet the task's accept and the person's rules.

use super::*;

#[derive(Default)]
pub(in crate::runtime::server) struct Evidence {
    shot: Option<i64>,
    metric: Option<i64>,
    /// The person's rules that it meets, where no accept line asks for it.
    shot_rule: Option<String>,
    metric_rule: Option<String>,
    /// The `$` lines of the person's rules that the member's own runs meet.
    pub(in crate::runtime::server) runs: Vec<String>,
    /// The rows of the rules that nothing met.
    rows: Vec<Receipt>,
}

impl Evidence {
    /// Whether task `id` has a shot, `given` now or before; else an approved
    /// part's counts.
    fn find_shot(&mut self, hub: &Hub, id: i64, given: bool) -> stoolap::Result<bool> {
        if given || hub.write(|s| s.shot_given(id))? {
            return Ok(true);
        }
        self.shot = hub.part_evidence(id, true)?;
        Ok(self.shot.is_some())
    }

    fn find_metric(&mut self, hub: &Hub, id: i64, owner: &str) -> stoolap::Result<bool> {
        if hub.write(|s| s.measured(id, owner))? {
            return Ok(true);
        }
        self.metric = hub.part_evidence(id, false)?;
        Ok(self.metric.is_some())
    }

    /// Adds what meets `needs`, the evidence that the person's rules ask for
    /// at commit `sha`, or says what is missing. `accept` has asked for its
    /// own before; the check runs its `$` lines.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime::server) fn meet(
        &mut self,
        hub: &Hub,
        id: i64,
        owner: &str,
        shot: bool,
        sha: &str,
        note: &str,
        accept: &str,
        needs: Vec<evidence::Need>,
        bad: Vec<Receipt>,
    ) -> stoolap::Result<Result<(), String>> {
        use evidence::Item;
        self.rows = bad;
        let asked = |start: &str| accept.lines().any(|l| l.starts_with(start));
        let mut missing = Vec::new();
        for need in needs {
            let met = match &need.item {
                Item::Shot if asked("shot:") => true,
                Item::Metric if asked("metric:") => true,
                Item::Shot => {
                    let met = self.find_shot(hub, id, shot)?;
                    self.shot_rule = met.then(|| need.rule());
                    met
                }
                Item::Metric => {
                    let met = self.find_metric(hub, id, owner)?;
                    self.metric_rule = met.then(|| need.rule());
                    met
                }
                Item::Command(cmd) => {
                    let line = format!("$ {cmd}");
                    let in_check = accept.lines().filter_map(|l| l.strip_prefix("$ ")).any(|l| evidence::same_command(l, cmd));
                    let ran = !in_check && !hub.read(|s| s.passed_lines(id, sha, &line, crate::rules::command_words))?.is_empty();
                    if ran {
                        self.runs.push(line);
                    }
                    in_check || ran
                }
            };
            if met {
                continue;
            }
            match evidence::reason(note, &need.item) {
                Some(why) => self.rows.push(need.not_needed(why, owner)),
                None => missing.push(need),
            }
        }
        Ok(if missing.is_empty() { Ok(()) } else { Err(evidence::refusal(id, &missing)) })
    }

    pub(in crate::runtime::server) fn write_sources(&self, out: &mut String) {
        let _ = match (self.shot, self.metric) {
            (Some(shot), Some(metric)) => write!(out, "\nEvidence: shot from task {shot}, metric from task {metric}."),
            (Some(shot), None) => write!(out, "\nEvidence: shot from task {shot}."),
            (None, Some(metric)) => write!(out, "\nEvidence: metric from task {metric}."),
            (None, None) => Ok(()),
        };
    }

    /// The receipt rows of what the members gave with a delivery: `shot`,
    /// the png of this `done`, and the measurements at commit `sha`; for a
    /// criterion of `accept` or a rule that neither meets, where its evidence
    /// is from. The rules that nothing met come last.
    pub(in crate::runtime::server) fn receipt(
        &self,
        s: &Session,
        id: i64,
        owner: &str,
        shot: Option<&str>,
        sha: Option<&str>,
        accept: &str,
    ) -> stoolap::Result<Vec<Receipt>> {
        let criterion = |start: &str| accept.lines().find(|l| l.starts_with(start));
        let wants = (criterion("shot:").or(self.shot_rule.as_deref()), criterion("metric:").or(self.metric_rule.as_deref()));
        let mut rows = Vec::new();
        let named = |part: Option<i64>| Ok::<_, stoolap::Error>(s.last_shot(part.unwrap_or(id))?.unwrap_or_default());
        match (shot, self.shot, wants.0) {
            (Some(label), ..) => {
                let name = Path::new(label).file_name().map_or(label.into(), |n| n.to_string_lossy());
                rows.push(Receipt::given(ReceiptKind::Shot, name.into_owned(), None, owner, wants.0));
            }
            (None, part, Some(_)) => {
                let from = part.map_or("from an earlier done".to_owned(), |part| format!("from task {part}"));
                rows.push(Receipt::given(ReceiptKind::Shot, named(part)?, Some(from), owner, wants.0));
            }
            (None, _, None) => {}
        }
        let measured = s.metrics_at(id, owner, sha)?;
        if measured.is_empty() && wants.1.is_some() {
            let from = self.metric.map_or("measured before this delivery".to_owned(), |part| format!("from task {part}"));
            rows.push(Receipt::given(ReceiptKind::Metric, String::new(), Some(from), owner, wants.1));
        }
        rows.extend(measured.into_iter().map(|(member, what)| Receipt::given(ReceiptKind::Metric, what, None, &member, wants.1)));
        rows.extend(self.rows.iter().cloned());
        Ok(rows)
    }
}

/// Check all evidence before a copy, check or review. Use an approved part
/// only for evidence the task does not have itself.
pub(in crate::runtime::server) fn done_evidence(hub: &Hub, id: i64, owner: &str, shot: bool, accept: &str) -> stoolap::Result<Result<Evidence, String>> {
    let mut sources = Evidence::default();
    let mut missing_shot = accept.lines().find(|l| l.starts_with("shot:"));
    let mut missing_metric = accept.lines().find(|l| l.starts_with("metric:"));
    if missing_shot.is_some() && sources.find_shot(hub, id, shot)? {
        missing_shot = None;
    }
    if missing_metric.is_some() && sources.find_metric(hub, id, owner)? {
        missing_metric = None;
    }
    let mut why = match (missing_shot, missing_metric) {
        (Some(shot), Some(metric)) => format!(
            "task {id}'s accept asks for a shot (\"{shot}\") and a measurement (\"{metric}\"). \
             Record it with metric on task {id}, then call done again with shot, a png in your worktree."
        ),
        (Some(l), None) => format!("task {id}'s accept asks for a shot (\"{l}\"). Call done again with shot, a png in your worktree."),
        (None, Some(l)) => format!("task {id}'s accept asks for a measurement (\"{l}\"). Record it with metric on task {id}, then call done again."),
        (None, None) => return Ok(Ok(sources)),
    };
    sources.write_sources(&mut why);
    Ok(Err(why))
}
