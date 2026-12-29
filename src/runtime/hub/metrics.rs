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

//! The tasks' measurements and costs: records them and keeps the
//! measurements in memory, so no frame reads their table again.

use super::*;

impl Hub {
    /// Calls `f` with each task's measurements by name, in task and name
    /// order: the table is read on the first call only.
    pub fn measured<T>(&self, f: impl FnOnce(&[Measured]) -> T) -> stoolap::Result<T> {
        let mut st = self.lock();
        let State { session, measured, .. } = &mut *st;
        if measured.is_none() {
            let mut all = Vec::new();
            session.metrics(&mut all)?;
            *measured = Some(all);
        }
        Ok(f(measured.as_deref().unwrap_or_default()))
    }

    /// Records a measurement on task `task`, and keeps it with the others
    /// read: returns the first value measured by that name on it and how
    /// many there are, this one too.
    #[allow(clippy::too_many_arguments)]
    pub fn add_metric(
        &self,
        task: i64,
        author: &str,
        name: &str,
        value: f64,
        unit: Option<&str>,
        sha: Option<&str>,
        note: Option<&str>,
    ) -> stoolap::Result<(f64, i64)> {
        let mut st = self.lock();
        // The insert may have landed before the count failed: the next
        // read loads the table again.
        let (first, n) = st.session.add_metric(task, author, name, value, unit, sha, note).inspect_err(|_| st.measured = None)?;
        if let Some(all) = &mut st.measured {
            let unit = unit.unwrap_or_default().to_owned();
            let paid = crate::store::paid_of(name, author, note.unwrap_or_default(), value);
            match all.binary_search_by(|m| (m.task, m.name.as_str()).cmp(&(task, name))) {
                Ok(i) => {
                    let m = &mut all[i];
                    (m.last, m.unit, m.n) = (value, unit, n);
                    m.values.push(value);
                    // collab's last row decides
                    if let Some(paid) = paid {
                        m.paid = paid;
                    }
                }
                Err(i) => all.insert(i, Measured { task, name: name.to_owned(), first, last: value, unit, n, values: vec![value], paid: paid.flatten() }),
            }
        }
        Ok((first, n))
    }

    /// Keeps what a member spent on task `task` it gave back, and how it
    /// paid: in the metrics table as collab's, not with the measurements
    /// read.
    pub fn add_cost_part(&self, task: i64, value: f64, paid: crate::store::Paid) -> stoolap::Result<()> {
        self.lock().session.add_metric(task, SYSTEM, crate::store::COST_PART, value, Some("$"), None, paid.note()).map(drop)
    }
}
