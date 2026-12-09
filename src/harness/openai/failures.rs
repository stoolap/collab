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

//! The local log of failed OpenAI API responses (task 1062): what the
//! service said, so the person can see why a response did not complete.
//! It keeps no key, no Authorization header, no request body and no item
//! of the conversation. A successful request writes nothing.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::responses::{ApiFailure, ApiLimit};
use crate::store;

const FILE: &str = "openai-api-errors.log";

/// The most the log may be: past it, its older half goes.
const MAX: u64 = 1 << 20;

/// Where the log is; in a test, in its own collab home (task 1061).
pub(crate) fn path() -> Option<PathBuf> {
    super::api_key::home().ok().map(|home| home.join(FILE))
}

/// Adds a line for each of `failures`, the tries of `row`'s request: the
/// log's path, or none when it cannot be written. The turn goes on.
pub(super) fn write(row: &store::Request, failures: &[ApiFailure]) -> Option<PathBuf> {
    let path = path()?;
    let mut text = String::new();
    for failure in failures {
        text.push_str(&line(row, failure, super::turn::now_ms()));
        text.push('\n');
    }
    append(&path, text.as_bytes(), MAX).ok()?;
    Some(path)
}

fn line(row: &store::Request, f: &ApiFailure, at: i64) -> String {
    let limit = |l: &ApiLimit| serde_json::json!({"remaining": l.remaining, "reset_ms": l.reset.map(|r| r.as_millis() as u64)});
    serde_json::json!({
        "at_ms": at,
        "member": row.name,
        "model": row.model,
        "kind": row.kind,
        "try": f.try_no,
        "retried": f.retried,
        "event": f.event,
        "status": f.status,
        "code": f.code,
        "type": f.kind,
        "reason": f.reason,
        "request_id": f.request_id,
        "requests": limit(&f.limits.requests),
        "tokens": limit(&f.limits.tokens),
        "message": f.message,
    })
    .to_string()
}

/// Appends `text` to the log at `path`, made 0600, in one write. A log
/// over `max` keeps only its newer half first, cut at a line's end, in a
/// new file renamed over it: a cut that stops half way leaves the old log.
/// Members write from their own threads: one lock keeps their lines whole.
fn append(path: &Path, text: &[u8], max: u64) -> io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let open = |path: &Path, append: bool| {
        let mut o = std::fs::OpenOptions::new();
        o.create(true).write(true);
        if append {
            o.append(true);
        } else {
            o.truncate(true);
        }
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o.open(path)
    };
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    if size + text.len() as u64 > max {
        let old = std::fs::read(path)?;
        let half = old.len() / 2;
        let start = old[half..].iter().position(|&b| b == b'\n').map_or(old.len(), |i| half + i + 1);
        let new = path.with_extension("log.new");
        let mut kept = old[start..].to_vec();
        kept.extend_from_slice(text);
        open(&new, false)?.write_all(&kept)?;
        return std::fs::rename(&new, path);
    }
    open(path, true)?.write_all(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_private_and_keeps_its_newer_half() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        for n in 0..10 {
            append(&path, format!("line {n}\n").as_bytes(), 40).unwrap();
        }
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.len() <= 40 && kept.ends_with("line 9\n") && kept.starts_with("line "), "{kept}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
