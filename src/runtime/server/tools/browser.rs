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

//! The `browser` tool: who may call it, its checks and approvals, and the
//! journal that keeps a call from running twice.

use super::*;

impl Conn {
    pub(super) fn browser_async(self: &Arc<Self>, id: &str, call: Call<'_>, b: &mut Bufs) {
        let input = match args::<serde_json::Value>(call.arguments) {
            Ok(input) => input,
            Err(e) => return mcp::tool_text(&mut b.out, id, &format!("Invalid browser input: {e}"), true),
        };
        let call_id = if self.acp {
            let session = self.session.saved_session(&self.name).ok().flatten().map(|(id, _)| id);
            let caller = call.meta.as_ref().map(CallMeta::caller);
            if let Err(why) = crate::runtime::forward::acp_caller(caller.as_ref(), session.as_deref()) {
                return mcp::tool_text(&mut b.out, id, why, true);
            }
            match crate::runtime::forward::browser_acp_key(&input) {
                Ok(key) => key,
                Err(why) => return mcp::tool_text(&mut b.out, id, why, true),
            }
        } else {
            let Some(key) = call.meta.and_then(|m| m.tool_use_id).filter(|key| !key.is_empty()) else {
                return mcp::tool_text(&mut b.out, id, "Claude Code did not give the browser call an ID. No step ran.", true);
            };
            format!("browser:{key}")
        };
        let key = id.to_owned();
        let conn = self.clone();
        let work = self.hub.question_call(&self.name);
        let flag = work.stop.clone();
        self.forwarding().push((key.clone(), flag.clone()));
        let worker = crate::platform::log::spawn(thread::Builder::new().name("browser".into()), move || {
            let no_images = if conn.acp {
                Some("this Antigravity session has no verified image path")
            } else {
                (!conn.query.browser_images()).then_some("this browser tool version has no shot step; renew the session")
            };
            let result = match conn.hub.admit() {
                Some(_admitted) => conn.browser(input, &call_id, &work.stop, None, no_images, conn.query.browser_sites()),
                None => crate::browser::Output::error("Collab is closing."),
            };
            {
                let mut running = conn.forwarding();
                let Some(at) = running.iter().position(|(_, stop)| Arc::ptr_eq(stop, &work.stop)) else { return };
                running.remove(at);
            }
            drop(work);
            let mut out = Vec::new();
            if let Some(image) = &result.image {
                let (mime, data) = image.mime_and_data();
                mcp::tool_images(&mut out, &key, &result.text, &[mcp::ToolImage::Base64(mime, data)], result.is_error);
            } else {
                mcp::tool_text(&mut out, &key, &result.text, result.is_error);
            }
            conn.write(&out);
        });
        match worker {
            Ok(worker) => self.own_worker(worker),
            Err(e) => {
                self.forwarding().retain(|(_, stop)| !Arc::ptr_eq(stop, &flag));
                mcp::tool_text(&mut b.out, id, &format!("Cannot start the browser call: {e}"), true);
            }
        }
    }

    pub(in crate::runtime::server) fn browser(
        &self,
        input: serde_json::Value,
        id: &str,
        stop: &AtomicBool,
        native_session: Option<&str>,
        no_images: Option<&str>,
        sites: bool,
    ) -> crate::browser::Output {
        use crate::browser::{Call, Output};
        use crate::platform::{paths, scratch};
        let stopped = || stop.load(Ordering::Acquire) || self.hub.is_stopping();
        if stopped() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        match crate::browser::shot_count(&input) {
            0 => {}
            1 => {
                if let Some(why) = no_images {
                    return Output::error(format!("Shot refused: {why}. No step ran."));
                }
            }
            _ => return Output::error("Give at most one shot per browser call. No step ran."),
        }
        if (paths::planning_file(&self.data, &self.name).is_file() || (self.acp && self.hub.fixed_acp_plan()))
            && let Some(why) = crate::rules::browser_plan_refusal(&input)
        {
            return Output::error(why);
        }
        let member_journal = crate::store::mcp_calls(&self.name);
        let journal = native_session.unwrap_or(&member_journal);
        match self.session.call_of(journal, id) {
            Ok(Some(crate::store::Call::Done { text, is_error })) => return Output::from_record(text, is_error),
            Ok(Some(crate::store::Call::Started(_))) => return Output::error("The browser call may have taken effect. Collab did not repeat it."),
            Err(e) => return Output::error(format!("Collab cannot read the browser call: {e}")),
            Ok(None) => {}
        }
        let earlier = match self
            .session
            .browser_called(journal)
            .and_then(|earlier| if !earlier && native_session.is_some() { self.session.browser_called(&member_journal) } else { Ok(earlier) })
        {
            Ok(earlier) => earlier,
            Err(e) => return Output::error(format!("Collab cannot read the browser history: {e}")),
        };
        let tree = self.data.join("worktrees").join(&self.name);
        let tree = if tree.is_dir() { tree } else { self.root.to_path_buf() };
        let scratch = match scratch::root(&self.data).and_then(|root| scratch::member_dir(&root, &self.name).map_err(|e| e.to_string())) {
            Ok(scratch) => scratch,
            Err(e) => return Output::error(format!("Cannot find the browser's scratch directory: {e}")),
        };
        if stopped() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        if let Err(e) = self.session.call_started(journal, id, "browser") {
            return Output::error(format!("Collab cannot keep the browser call: {e}. No step ran."));
        }
        let (data, name, cwd, codex) = (self.data.clone(), self.name.clone(), tree.clone(), self.codex);
        let check_file = Arc::new(move |path: &Path| {
            let input = serde_json::json!({"file_path":path});
            match crate::rules::verdict(&data, Some(&name), "Read", &input, &cwd, codex, false) {
                Some(crate::rules::Verdict::Deny(denial)) => Some(denial.reason),
                Some(crate::rules::Verdict::Ask(reason)) => Some(reason),
                None => None,
            }
        });
        let saved = |stop: &dyn Fn() -> bool| crate::runtime::browser_approval::saved(&self.hub, stop);
        let approve = |origin: &crate::browser::Origin, stop: &dyn Fn() -> bool| {
            crate::runtime::browser_approval::approve(&self.hub, &self.name, origin, stop).map(|picked| picked != crate::mcp_tools::Approval::Deny)
        };
        let site = sites.then_some(crate::browser::Site {
            saved: &saved,
            approve: &approve,
            #[cfg(test)]
            proxy: None,
        });
        let result =
            self.hub.personal_mcp.browser.run(Call { member: &self.name, tree: &tree, scratch: &scratch, input, earlier, stop: &stopped, check_file, site });
        if let Err(e) = self.session.call_done(journal, id, &result.record(), result.is_error) {
            return Output::error(format!("Collab cannot keep the browser result: {e}. A step may have taken effect. Collab did not repeat it."));
        }
        result
    }
}
