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

//! The weekly account quota from `agy usage --json`.

use std::{io, process::Command, sync::atomic::AtomicBool, time::Duration};

use serde_json::Value;

#[derive(Debug, PartialEq)]
pub(crate) struct WeeklyQuota {
    pub group: String,
    pub name: String,
    pub remaining: f64,
    pub reset: Option<chrono::DateTime<chrono::FixedOffset>>,
}

pub(crate) fn read_weekly_quota(program: &str, stop: &AtomicBool, limit: Duration) -> io::Result<Vec<WeeklyQuota>> {
    let bytes = super::external_output(Command::new(program).args(["usage", "--json"]), stop, limit)?;
    parse(&bytes)
}

fn parse(bytes: &[u8]) -> io::Result<Vec<WeeklyQuota>> {
    // The discarded envelope can contain account and response text.
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Antigravity usage did not contain weekly quota");
    let json: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let label = |value: &Value| value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>());
    let mut quotas = Vec::new();
    for group in json["command"]["data"]["groups"].as_array().ok_or_else(invalid)? {
        let Some(buckets) = group["buckets"].as_array() else { continue };
        for bucket in buckets.iter().filter(|b| b["window"] == "weekly") {
            let Some(remaining) = bucket["remaining_fraction"].as_f64().filter(|f| (0.0..=1.0).contains(f)) else { continue };
            quotas.push(WeeklyQuota {
                group: label(&group["name"]).unwrap_or_else(|| "Unnamed group".into()),
                name: label(&bucket["name"]).or_else(|| label(&bucket["id"])).unwrap_or_else(|| "Weekly quota".into()),
                remaining,
                reset: bucket["reset_time"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()),
            });
        }
    }
    if quotas.is_empty() { Err(invalid()) } else { Ok(quotas) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_quota_reads_each_group_and_ignores_the_envelope() {
        let quotas = parse(include_bytes!("../../../tests/fixtures/agy-usage.json")).unwrap();
        assert_eq!(quotas.len(), 3);
        assert_eq!(
            quotas.iter().map(|q| (q.group.as_str(), q.name.as_str(), q.remaining)).collect::<Vec<_>>(),
            [("Group A", "Weekly A", 0.75), ("Group A", "Weekly B", 0.0), ("Group B", "Weekly C", 0.32),]
        );
        assert_eq!(quotas[0].reset.unwrap().to_rfc3339(), "2030-01-02T09:00:00+00:00");
        assert!(quotas[1].reset.is_none());
        assert!(parse(br#"{"response":"account@example.invalid"}"#).is_err());
    }
}
