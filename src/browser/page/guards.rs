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

use std::collections::VecDeque;

use serde_json::{Value, json};

use crate::browser::cdp::EventCommand;

pub(super) struct Guards {
    main_target: Value,
    popup_urls: VecDeque<String>,
    notices: Vec<String>,
    cut: bool,
}

impl Guards {
    pub(super) fn new(main_target: Value) -> Self {
        Self { main_target, popup_urls: VecDeque::new(), notices: Vec::new(), cut: false }
    }

    pub(super) fn keep(&mut self, session: &str, event: &Value) -> Option<EventCommand> {
        let params = &event["params"];
        match event["method"].as_str()? {
            "Browser.downloadWillBegin" => self.note("Download refused", params["suggestedFilename"].as_str().unwrap_or_default()),
            "Target.attachedToTarget" if event["sessionId"].is_null() && params["targetInfo"]["type"] == "page" => {
                let target = &params["targetInfo"];
                if target["targetId"] != self.main_target {
                    let requested = self.popup_urls.pop_front().unwrap_or_default();
                    let url = target["url"].as_str().filter(|url| !url.is_empty()).unwrap_or(&requested);
                    self.note("Popup closed", url);
                    return Some(EventCommand { session: None, method: "Target.closeTarget", params: json!({"targetId": target["targetId"]}) });
                }
            }
            method if event["sessionId"] == session => match method {
                "Page.javascriptDialogOpening" => {
                    let kind = params["type"].as_str().unwrap_or("unknown");
                    let accept = kind == "beforeunload";
                    let decision = if accept { "accepted" } else { "dismissed" };
                    self.note(&format!("Dialog {kind} {decision}"), params["message"].as_str().unwrap_or_default());
                    return Some(EventCommand { session: Some(session.into()), method: "Page.handleJavaScriptDialog", params: json!({"accept":accept}) });
                }
                "Page.fileChooserOpened" => self.note("File chooser canceled", ""),
                "Page.windowOpen" if self.popup_urls.len() < 40 => {
                    let url = params["url"].as_str().unwrap_or_default();
                    self.popup_urls.push_back(url[..url.floor_char_boundary(512)].into());
                }
                _ => {}
            },
            _ => {}
        }
        None
    }

    fn note(&mut self, label: &str, detail: &str) {
        if self.notices.len() == 40 {
            self.cut = true;
            return;
        }
        let mut line = label.to_owned();
        if !detail.is_empty() {
            line.push_str(": ");
            let end = detail.floor_char_boundary(512);
            line.extend(detail[..end].chars().map(|c| if c.is_control() { ' ' } else { c }));
            if end < detail.len() {
                line.push('…');
            }
        }
        self.notices.push(line);
    }

    pub(super) fn take(&mut self) -> Vec<String> {
        let mut notices = std::mem::take(&mut self.notices);
        if std::mem::take(&mut self.cut) {
            notices.push("More browser notices were cut.".into());
        }
        self.popup_urls.clear();
        notices
    }
}
