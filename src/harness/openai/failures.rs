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

//! The local log of failed OpenAI API responses, so the person can see why
//! a response did not complete. A code, type or reason is a name of Collab's
//! own list (responses.rs), else "unrecognized code": the list grows from
//! OpenAI's documentation and Codex's source, not from this log.
//! It keeps no key, no Authorization header, no request body and no item
//! of the conversation. A successful request writes nothing.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::responses::{ApiFailure, ApiLimit};
use crate::store;

const FILE: &str = "openai-api-errors.log";

/// The most the log may be: past it, its older half goes.
const MAX: u64 = 1 << 20;

/// Where the log is; in a test, in its own collab home.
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
        "diagnostic": f.code_or_type(),
        "reason": f.reason,
        "request_id": f.request_id,
        "requests": limit(&f.limits.requests),
        "tokens": limit(&f.limits.tokens),
        "dropped": f.dropped,
        "message_bytes": f.message_bytes,
        "usage": f.usage.map(|u| serde_json::json!({"input": u.input, "cached": u.cached, "output": u.output, "reasoning": u.reasoning})),
    })
    .to_string()
}

/// Appends `text` to the log at `path`, made 0600, in one write. A log
/// that `text` takes over `max` keeps only the newer half of both, cut at
/// a line's start, in a new file renamed over it: a cut that stops half
/// way leaves the old log. Members write from their own threads: one lock
/// keeps their lines whole. A line is a few hundred bytes: its texts are
/// plain and at most 64 bytes each (ApiFailure).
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
        crate::platform::files::private_mode(&mut o).open(path)
    };
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    if size + text.len() as u64 > max {
        let mut all = match std::fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            r => r?,
        };
        all.extend_from_slice(text);
        let cut = all.len().saturating_sub(usize::try_from(max / 2).unwrap_or(usize::MAX));
        let start = if cut == 0 { 0 } else { all[cut - 1..].iter().position(|&b| b == b'\n').map_or(all.len(), |i| cut + i) };
        let new = path.with_extension("log.new");
        open(&new, false)?.write_all(&all[start..])?;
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
        // the first write over the limit into no log yet is kept too
        append(&path, b"line 0\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\n", 40).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "line 5\nline 6\n");
        for n in 7..30 {
            append(&path, format!("line {n}\n").as_bytes(), 40).unwrap();
            let kept = std::fs::read_to_string(&path).unwrap();
            assert!(kept.len() <= 40 && kept.ends_with(&format!("line {n}\n")) && kept.starts_with("line "), "{kept}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    /// A line has a bound far below MAX: each text is at most 64 bytes.
    #[test]
    fn a_line_is_short_whatever_the_service_sent() {
        let long = "x".repeat(64);
        let limit = ApiLimit { limit: Some(u64::MAX), remaining: Some(u64::MAX), reset: Some(std::time::Duration::MAX) };
        let failure = ApiFailure {
            event: "response.incomplete",
            status: u16::MAX,
            code: Some("chatpass_v2_invalid_authorization_context"),
            kind: Some("chatpass_v2_invalid_authorization_context"),
            reason: Some("chatpass_v2_invalid_authorization_context"),
            request_id: Some(long),
            limits: super::super::responses::ApiLimits { requests: limit, tokens: limit, project_tokens: limit },
            retry_after: None,
            try_no: u32::MAX,
            retried: true,
            // each field is dropped once at most, as not plain or echoed
            dropped: vec!["request_id", "reason", "type", "code"],
            message_bytes: usize::MAX,
            usage: None,
        };
        let row = store::Request { name: "a-member-name", session: "s", turn: 1, seq: 0, kind: "transition", model: "a-model-name", effort: None };
        assert!(line(&row, &failure, i64::MIN).len() < 1024);
    }
}
