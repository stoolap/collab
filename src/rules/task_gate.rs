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

//! The gate of a member whose claimed task starts in a new conversation: a
//! file in collab's data. While it is there, the hook, a process of its
//! own, refuses each tool call of the turn that collab ends.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

const DIR: &str = "task-starts";

/// On an error, this call closed nothing; a gate that another claim closed
/// stays.
pub(crate) fn close(data: &Path, member: &str, task: i64) -> io::Result<()> {
    let dir = data.join(DIR);
    std::fs::create_dir_all(&dir)?;
    let written = File::create_new(dir.join(member))?.write_all(task.to_string().as_bytes());
    if written.is_err() {
        open(data, member);
    }
    written
}

/// What the member reads for a call it makes after the claim; none: its
/// gate is open.
pub(crate) fn refusal(data: &Path, member: &str) -> Option<String> {
    let task = std::fs::read_to_string(data.join(DIR).join(member)).ok()?;
    Some(format!("Task {task} starts in a new conversation. End your turn."))
}

/// The turn is over: its conversation may use tools in a later one.
pub(crate) fn open(data: &Path, member: &str) {
    removed(std::fs::remove_file(data.join(DIR).join(member)));
}

/// No turn runs when collab starts, so no gate of its last run stays.
pub(crate) fn open_all(data: &Path) {
    removed(std::fs::remove_dir_all(data.join(DIR)));
}

fn removed(result: io::Result<()>) {
    if let Err(e) = result
        && e.kind() != io::ErrorKind::NotFound
    {
        crate::log!("collab: could not open a member's task gate: {e}");
    }
}
