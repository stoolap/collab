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

use std::path::Path;

use serde_json::Value;

pub(crate) type CheckFile = Box<dyn Fn(&Path) -> Option<String> + Send + Sync>;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // The stub does not open a page or a file.
pub(crate) struct Call<'a> {
    pub(crate) member: &'a str,
    pub(crate) tree: &'a Path,
    pub(crate) scratch: &'a Path,
    pub(crate) input: Value,
    pub(crate) earlier: bool,
    pub(crate) stop: &'a dyn Fn() -> bool,
    pub(crate) check_file: CheckFile,
}

pub(crate) struct Output {
    pub(crate) text: String,
    pub(crate) is_error: bool,
}

impl Output {
    pub(crate) fn error(text: impl Into<String>) -> Self {
        let mut text = text.into();
        if text.len() > TEXT_LIMIT {
            text.truncate(text.floor_char_boundary(TEXT_LIMIT - CUT.len()));
            text.push_str(CUT);
        }
        Self { text, is_error: true }
    }
}

pub(super) const TEXT_LIMIT: usize = 12_000;
pub(super) const CUT: &str = "\n[Output cut.]";

pub(crate) fn available() -> bool {
    #[cfg(target_os = "linux")]
    return super::process::Executable::installed().is_some();
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub(crate) struct Pool;

#[cfg(not(target_os = "linux"))]
impl Pool {
    pub(crate) fn run(&self, _: Call<'_>) -> Output {
        Output::error("The browser tool is not available on this system.")
    }

    pub(crate) fn end_member(&self, _: &str) {}

    pub(crate) fn close(&self) {}
}

#[cfg(target_os = "linux")]
pub(crate) use super::pool::Pool;
