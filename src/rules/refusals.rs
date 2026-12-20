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

//! Each refusal of collab's rules, kept so that an audit is one query: the
//! provider path that refuses a call writes one file under `refusals/` in
//! collab's data, and the main process moves the files into the
//! `refusals` table (`store::refusals`). A file, not the database: Claude
//! Code's hook is a process of its own. An allowed call writes nothing; a
//! failed write goes to collab's log and changes no decision.

use std::io::Write;
use std::path::Path;

use super::paths::{CREDENTIALS, HOLDS_CREDENTIALS};

/// The directory in collab's data that holds the refusals not yet moved.
pub const DIR: &str = "refusals";

/// The most characters of a call a refusal keeps.
const SAMPLE: usize = 300;

/// The rule id of a refusal about a credential or private settings: it
/// keeps no sample.
pub const CREDENTIAL: &str = "credential";

/// The rule ids of the refusals that a part of a reason names, first match
/// first. The reasons are the rules' own, so a changed one shows in the
/// test `each_reason_family_has_its_rule`.
const FAMILIES: &[(&str, &str)] = &[
    (CREDENTIALS, CREDENTIAL),
    (HOLDS_CREDENTIALS, CREDENTIAL),
    ("Only the person can change MCP servers", CREDENTIAL),
    ("MCP settings are private", CREDENTIAL),
    ("repository trust records", CREDENTIAL),
    ("is collab's, not yours to change", "protected-edit"),
    (" in place: each change", "in-place"),
    ("with a shell redirect or tee", "redirect"),
    ("Collab cannot check command", "read-unchecked"),
    ("Collab cannot resolve that path", "unresolved-write"),
    ("may write to", "protected-write"),
    ("Only reads can reach", "protected-write"),
    ("builds collab's main copy", "main-build"),
    ("this git changes", "git-branch"),
    ("Never pop the shared stash", "stash"),
    ("Never push another branch onto main", "push-main"),
    ("with --admin", "admin-merge"),
];

/// The rule id of a reason from collab's own checks: the family it names,
/// else `step`, the check that gave it.
pub(super) fn family(step: &'static str, reason: &str) -> &'static str {
    FAMILIES.iter().find(|(part, _)| reason.contains(part)).map_or(step, |(_, rule)| rule)
}

/// One refusal, as its file holds it: `at` in Unix milliseconds.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub struct Refusal {
    pub at: i64,
    pub member: String,
    pub provider: String,
    pub tool: String,
    pub rule: String,
    pub reason: String,
    pub sample: Option<String>,
}

/// Keep member `member`'s refused call of `tool` with `input` (a
/// provider's, `provider`), refused by `rule` with `reason`. The sample is
/// masked before it reaches the disk; a credential refusal keeps none.
pub fn record(data: &Path, member: &str, provider: &str, tool: &str, input: &serde_json::Value, rule: &str, reason: &str) {
    let refusal = Refusal {
        at: chrono::Utc::now().timestamp_millis(),
        member: member.into(),
        provider: provider.into(),
        tool: tool.into(),
        rule: rule.into(),
        reason: reason.into(),
        sample: (rule != CREDENTIAL).then(|| sample(input)),
    };
    if let Err(e) = write(&data.join(DIR), &refusal) {
        crate::log!("collab rules: a refusal of {member}'s {tool} call was not kept: {e}");
    }
}

/// The file of `refusal` in `dir`, made whole before its name shows: a
/// temporary file, readable by its owner only, renamed in.
fn write(dir: &Path, refusal: &Refusal) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new().prefix(".").suffix(".tmp").tempfile_in(dir)?;
    file.write_all(&serde_json::to_vec(refusal)?)?;
    let name = format!("{}-{}-{}.json", refusal.at, std::process::id(), file.path().file_name().and_then(|n| n.to_str()).unwrap_or_default().trim_matches('.'));
    file.persist(dir.join(name)).map_err(|e| e.error)?;
    Ok(())
}

/// What a refusal keeps of a call: its command, path or arguments, masked
/// and cut to `SAMPLE` characters.
pub fn sample(input: &serde_json::Value) -> String {
    let text = ["command", "cmd", "chars", "file_path", "path", "notebook_path"]
        .into_iter()
        .find_map(|key| input[key].as_str().map(str::to_owned))
        .unwrap_or_else(|| input.to_string());
    let masked = mask(&text);
    match masked.char_indices().nth(SAMPLE) {
        Some((at, _)) => format!("{}…", &masked[..at]),
        None => masked,
    }
}

/// The names of values that are credentials whatever they look like.
const SECRET_NAMES: [&str; 6] = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "KEY", "AUTH"];

/// `text` with each credential hidden: a known key's body, a Bearer token
/// or a URL's password (`tui::secrets::mask`), an `Authorization:`
/// header's value, and the value of an assignment or option whose name
/// says it is one (`API_TOKEN=x`, `--password x`).
pub fn mask(text: &str) -> String {
    let hidden = crate::tui::secrets::HIDDEN;
    let mut text = crate::tui::secrets::mask(text);
    // a header's value runs to its quote or its line's end
    const HEADER: &str = "authorization:";
    let mut from = 0;
    while let Some(at) = text[from..].to_ascii_lowercase().find(HEADER).map(|at| from + at + HEADER.len()) {
        let end = text[at..].find(['"', '\'', '\n']).map_or(text.len(), |e| at + e);
        text.replace_range(at..end, &format!(" {hidden}"));
        from = at + 1 + hidden.len();
    }
    let named = |name: &str| SECRET_NAMES.iter().any(|s| name.to_ascii_uppercase().contains(s));
    let mut out = String::with_capacity(text.len());
    let mut hide_next = false;
    for word in text.split_inclusive([' ', '\t', '\n']) {
        let (body, end) = word.split_at(word.trim_end_matches([' ', '\t', '\n']).len());
        let bare = body.trim_start_matches(['"', '\'', '-']);
        match bare.split_once(['=', ':']) {
            _ if hide_next && !body.is_empty() => {
                out.push_str(hidden);
                hide_next = false;
            }
            Some((name, value)) if named(name) && !value.is_empty() && !value.starts_with(hidden) => {
                out.push_str(&body[..body.len() - value.len()]);
                out.push_str(hidden);
            }
            None if body.starts_with("--") && named(bare) => {
                out.push_str(body);
                hide_next = true;
            }
            _ => out.push_str(body),
        }
        out.push_str(end);
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The refusals kept in `data` and not yet moved, oldest first.
    pub(crate) fn kept(data: &Path) -> Vec<Refusal> {
        let Ok(dir) = std::fs::read_dir(data.join(DIR)) else { return Vec::new() };
        let mut kept: Vec<Refusal> = dir.map(|e| serde_json::from_slice(&std::fs::read(e.unwrap().path()).unwrap()).unwrap()).collect();
        kept.sort_by_key(|r| r.at);
        kept
    }

    #[test]
    fn each_reason_family_has_its_rule() {
        for (reason, rule) in [
            (format!("Command 1 (cat): {CREDENTIALS}"), CREDENTIAL),
            (format!("Grep reads {HOLDS_CREDENTIALS}"), CREDENTIAL),
            (super::super::paths::mcp_settings_message(), CREDENTIAL),
            ("/x/check is collab's, not yours to change: post what should change in it".into(), "protected-edit"),
            (super::super::in_place_refusal("sed"), "in-place"),
            ("this writes a.txt with a shell redirect or tee. Change files".into(), "redirect"),
            ("Collab cannot check command 2 (awk) as a read.".into(), "read-unchecked"),
            ("Command 1 (mkdir) writes to $S. Collab cannot resolve that path, and it can reach collab's files.".into(), "unresolved-write"),
            ("Command 1 (rm) may write to /x. That path is collab's.".into(), "protected-write"),
            ("Command 1 (cargo) builds collab's main copy. Build it with".into(), "main-build"),
            ("this git changes main, main or another member's branch".into(), "git-branch"),
            ("Never pop the shared stash, nor apply".into(), "stash"),
            ("Never push another branch onto main, nor force main".into(), "push-main"),
            ("Never merge past a pull request's checks and review with --admin: ask the person.".into(), "admin-merge"),
        ] {
            assert_eq!(family("shell", &reason), rule, "{reason}");
        }
        assert_eq!(family("waits", "Do not leave python3 open to type into"), "waits");
    }

    #[test]
    fn a_sample_hides_credentials_and_is_bounded() {
        let key = "sk-ant-api03-abcdefghijklmnop0123456789";
        for (command, gone) in [
            (format!("curl -H 'x-api-key: {key}' https://api.example"), key),
            ("curl -H 'Authorization: Basic dXNlcjpwYXNz' https://x".into(), "dXNlcjpwYXNz"),
            ("curl -H \"Authorization: token abc123def\" https://x".into(), "abc123def"),
            ("git clone https://bob:hunter2pass@example.com/r.git".into(), "hunter2pass"),
            ("API_TOKEN=plainvalue cargo run".into(), "plainvalue"),
            ("export AWS_SECRET_ACCESS_KEY=plainvalue2".into(), "plainvalue2"),
            ("mysql --password hunter3 -u root".into(), "hunter3"),
            ("mysql --password=hunter4".into(), "hunter4"),
        ] {
            let kept = sample(&serde_json::json!({ "command": command }));
            assert!(!kept.contains(gone), "{kept}");
            assert!(kept.contains(crate::tui::secrets::HIDDEN), "{kept}");
        }
        assert_eq!(sample(&serde_json::json!({"command": "sed -i s/a/b/ README.md"})), "sed -i s/a/b/ README.md");
        let long = sample(&serde_json::json!({"command": "é".repeat(400)}));
        assert_eq!(long.chars().count(), SAMPLE + 1);
        assert_eq!(sample(&serde_json::json!({"file_path": "/x/check"})), "/x/check");
    }

    #[test]
    fn a_refusal_is_one_whole_file_its_owner_reads() {
        let data = tempfile::tempdir().unwrap();
        record(data.path(), "bob", "claude", "Bash", &serde_json::json!({"command": "API_KEY=abc sed -i x f"}), "in-place", "no");
        record(data.path(), "bob", "claude", "Read", &serde_json::json!({"file_path": "/home/bob/.collab/env/key"}), CREDENTIAL, "no");
        let files: Vec<_> = std::fs::read_dir(data.path().join(DIR)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 2);
        let kept = kept(data.path());
        assert!(kept.iter().all(|r| r.member == "bob" && r.provider == "claude"));
        let edit = kept.iter().find(|r| r.rule == "in-place").unwrap();
        assert_eq!(edit.sample.as_deref(), Some("API_KEY=…[secret] sed -i x f"));
        assert_eq!(kept.iter().find(|r| r.rule == CREDENTIAL).unwrap().sample, None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(files.iter().all(|f| std::fs::metadata(f).unwrap().permissions().mode() & 0o077 == 0));
        }
    }

    #[test]
    fn a_refusal_that_cannot_be_written_changes_nothing_else() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join(DIR), "a file where the directory goes").unwrap();
        record(data.path(), "bob", "claude", "Bash", &serde_json::json!({"command": "x"}), "redirect", "no");
        assert!(data.path().join(DIR).is_file());
    }
}
