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

//! The `compare_shots` tool: which PNG files a member may compare, and
//! where the previews are kept.

use super::*;

impl Conn {
    pub(in crate::runtime::server) fn compare_shots(
        &self,
        args: &serde_json::Value,
        dir: &Path,
        mode: &str,
        provider: &str,
        stop: &AtomicBool,
    ) -> Result<crate::runtime::media::shots::Comparison, String> {
        use crate::platform::scratch;
        use crate::rules::permit;
        use crate::runtime::media::shots;
        let stopped = || stop.load(Ordering::Acquire) || self.hub.is_stopping();
        if stopped() {
            return Err("The person stopped the turn.".into());
        }
        let path = |key| args.get(key).and_then(serde_json::Value::as_str).ok_or_else(|| format!("{key} must be a PNG path."));
        let (before, after) = (path("before")?, path("after")?);
        let check = |path: &Path| {
            let input = serde_json::json!({"file_path": path});
            match crate::rules::verdict(&self.data, Some(&self.name), "Read", &input, dir, self.codex, false) {
                Some(crate::rules::Verdict::Deny(denial)) => {
                    denial.keep(&self.data, &self.name, provider, "compare_shots", &input);
                    let why = denial.reason;
                    Err(format!("collab's rule: {why}"))
                }
                Some(crate::rules::Verdict::Ask(why)) => Err(why),
                None => Ok(()),
            }
        };
        check(Path::new(before))?;
        check(Path::new(after))?;
        let scratch = scratch::root(&self.data)?;
        let own = dir.canonicalize().ok();
        let mut result = shots::compare(before, after, dir, &self.data, &stopped, &mut |path, inside| {
            check(path)?;
            if inside {
                return Ok(());
            }
            if self.codex {
                return match permit::decide(&self.data, (&self.name, provider), dir, mode, "view_image", &serde_json::json!({"path": path})) {
                    permit::Decision::Allow => Ok(()),
                    permit::Decision::Deny(why) => Err(why),
                    permit::Decision::Ask => Err("This path needs approval. Compare Shots does not ask for approval.".into()),
                };
            }
            if own.as_ref().is_some_and(|root| path.starts_with(root))
                || path.starts_with(&scratch)
                || ["main", "attachments"].iter().any(|name| self.data.join(name).canonicalize().is_ok_and(|root| path.starts_with(root)))
            {
                return Ok(());
            }
            Err("This path is outside Collab's readable screenshot locations.".into())
        })?;
        if result.previews.is_some() {
            let task = self.session.latest_claim(&self.name).map_err(|e| e.to_string())?;
            let folder = match task {
                Some(id) => scratch::task_dir(&scratch, &self.name, id),
                None => scratch::member_dir(&scratch, &self.name),
            }
            .map_err(|e| e.to_string())?;
            shots::keep_previews(&mut result, &folder, &stopped)?;
        }
        Ok(result)
    }
}
