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
pub(super) const SAMPLE: usize = 300;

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
    record_with_focus(data, member, provider, tool, input, (rule, reason, None));
}

pub(super) fn record_with_focus(
    data: &Path,
    member: &str,
    provider: &str,
    tool: &str,
    input: &serde_json::Value,
    (rule, reason, focus): (&str, &str, Option<&str>),
) {
    let refusal = Refusal {
        at: chrono::Utc::now().timestamp_millis(),
        member: member.into(),
        provider: provider.into(),
        tool: tool.into(),
        rule: rule.into(),
        reason: mask(reason),
        sample: (rule != CREDENTIAL).then(|| sample_with_focus(input, focus)),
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
/// and cut to `SAMPLE` characters. A patch keeps only the files it names:
/// its body is source, whose secrets no mask finds.
fn sample_with_focus(input: &serde_json::Value, focus: Option<&str>) -> String {
    let files = |patch: &str| {
        let heads = ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "];
        let names: Vec<&str> = patch.lines().filter_map(|l| heads.iter().find_map(|h| l.strip_prefix(h))).map(str::trim).collect();
        format!("patch: {}", names.join(", "))
    };
    let text = ["command", "cmd", "chars", "file_path", "path", "notebook_path"]
        .into_iter()
        .find_map(|key| input[key].as_str().map(str::to_owned))
        .or_else(|| input["patch"].as_str().map(files))
        .unwrap_or_else(|| input.to_string());
    let masked = mask(&text);
    let Some((cut, _)) = masked.char_indices().nth(SAMPLE) else { return masked };
    // Trust a separately masked slice only if it also appears in the masked whole call.
    // For example, a header value can extend past a shell separator.
    if let Some(focus) = focus.map(mask).filter(|s| !s.is_empty())
        && let Some(at) = masked.find(&focus)
        && at != 0
        && at + focus.len() > cut
    {
        if let Some((cut, _)) = focus.char_indices().nth(SAMPLE) {
            return format!("{}…", &focus[..cut]);
        }
        let room = SAMPLE.saturating_sub(focus.chars().count() + 3);
        if room == 0 {
            return format!("{focus}…");
        }
        let head = masked[..at].char_indices().nth(room).map_or(at, |(cut, _)| cut);
        return format!("{focus} … {}…", &masked[..head]);
    }
    format!("{}…", &masked[..cut])
}

/// The names of values that are credentials whatever they look like.
const SECRET_NAMES: [&str; 6] = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "KEY", "AUTH"];

/// `text` with each credential hidden: a known key's body, a Bearer token
/// or a URL's password (`text::secrets::mask`), and the value of a name
/// that says it is one: `API_TOKEN=x`, `--password x`, a header
/// `X-Api-Key: x`. A quoted value is hidden to its closing quote, a value
/// inside quotes to their end, a `name: value` outside quotes to its
/// line's end, any other value to the next blank.
pub fn mask(text: &str) -> String {
    let hidden = crate::text::secrets::HIDDEN;
    let text = crate::text::secrets::mask(text);
    let bytes = text.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let named = |name: &str| SECRET_NAMES.iter().any(|s| name.to_ascii_uppercase().contains(s));
    let find = |from: usize, stop: &dyn Fn(u8) -> bool| bytes[from..].iter().position(|&b| stop(b)).map_or(bytes.len(), |e| from + e);
    let mut out = String::with_capacity(text.len());
    // the quote the scan is inside
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        if !is_word(bytes[i]) {
            let c = text[i..].chars().next().unwrap_or_default();
            match (quote, bytes[i]) {
                (None, q @ (b'"' | b'\'')) => quote = Some(q),
                (Some(q), b) if q == b => quote = None,
                _ => {}
            }
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let start = i;
        let end = find(i, &|b| !is_word(b));
        let name = &text[i..end];
        out.push_str(name);
        i = end;
        if !named(name) {
            continue;
        }
        // the separator: after a quoted name's closing quote (`"api_key": x`)
        let mut k = end;
        let mut inside = quote;
        if let Some(&q @ (b'"' | b'\'')) = bytes.get(k)
            && start > 0
            && bytes[start - 1] == q
        {
            k += 1;
            if inside == Some(q) {
                inside = None;
            }
        }
        // `NAME=x`, `NAME = "x"`, `Name: x`, `--name x`
        let not_blank = |b: u8| b != b' ' && b != b'\t';
        let sep = find(k, &not_blank);
        let colon = bytes.get(sep) == Some(&b':');
        match bytes.get(sep) {
            Some(b'=' | b':') => k = find(sep + 1, &not_blank),
            _ if name.starts_with("--") && sep > k => k = sep,
            _ => continue,
        }
        if text[k..].starts_with(hidden) {
            continue;
        }
        // a value ends at its stop, not at an escaped one (`"a\"b"`, `a\ b`)
        let value_end = |from: usize, stop: &dyn Fn(u8) -> bool| {
            let mut j = from;
            while j < bytes.len() && !stop(bytes[j]) {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            j.min(bytes.len())
        };
        let quoted = matches!(bytes.get(k), Some(b'"' | b'\''));
        let (from, to) = match (bytes.get(k), inside) {
            (Some(&q), _) if quoted => (k + 1, value_end(k + 1, &|b| b == q)),
            (_, Some(q)) => (k, value_end(k, &|b| b == q || b == b'\n')),
            _ if colon => (k, value_end(k, &|b| b == b'\n')),
            _ => (k, value_end(k, &|b| b.is_ascii_whitespace())),
        };
        if to == from {
            continue;
        }
        out.push_str(&text[i..from]);
        out.push_str(hidden);
        quote = inside;
        // a quoted value's own closing quote closes no outer one
        i = if quoted && to < bytes.len() {
            out.push(bytes[to] as char);
            to + 1
        } else {
            to
        };
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn sample(input: &serde_json::Value) -> String {
        sample_with_focus(input, None)
    }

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
            ("this git changes branch main, which is not yours to change".into(), "git-branch"),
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
            ("PASSWORD='fake first second' make".into(), "second"),
            ("mysql --password \"fake second\" -u root".into(), "second"),
            ("curl -H 'X-Api-Key: fakevalue' https://x".into(), "fakevalue"),
            ("curl -d '{\"api_key\": \"fakevalue\"}' https://x".into(), "fakevalue"),
            ("printf 'Authorization: Basic fake second\\n'".into(), "second"),
        ] {
            let kept = sample(&serde_json::json!({ "command": command }));
            assert!(!kept.contains(gone), "{kept}");
            assert!(kept.contains(crate::text::secrets::HIDDEN), "{kept}");
        }
        assert_eq!(mask("A_TOKEN='x y' z --key v w"), "A_TOKEN='…[secret]' z --key …[secret] w");
        assert_eq!(mask(r#"PASSWORD="fake\"tailvalue" make"#), "PASSWORD=\"…[secret]\" make");
        assert_eq!(mask(r"PASSWORD=fake\ tailvalue make"), "PASSWORD=…[secret] make");
        assert_eq!(mask("+API_TOKEN = \"fakevalue\"\n+b"), "+API_TOKEN = \"…[secret]\"\n+b");
        let patch =
            "*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n@@\n+API_TOKEN = \"fakevalue\"\n*** Add File: c.rs\n+x\n*** End Patch\n";
        assert_eq!(sample(&serde_json::json!({ "patch": patch })), "patch: src/a.rs, src/b.rs, c.rs");
        assert_eq!(mask("curl -H 'X-Api-Key: v w' -s"), "curl -H 'X-Api-Key: …[secret]' -s");
        assert_eq!(sample(&serde_json::json!({"command": "sed -i s/a/b/ README.md"})), "sed -i s/a/b/ README.md");
        let long = sample(&serde_json::json!({"command": "é".repeat(400)}));
        assert_eq!(long.chars().count(), SAMPLE + 1);
        assert_eq!(sample(&serde_json::json!({"file_path": "/x/check"})), "/x/check");
    }

    #[test]
    fn a_focus_does_not_restore_text_hidden_in_the_whole_call() {
        let focus = "git branch -f main HEAD";
        let input = serde_json::json!({"command": format!("{}Authorization: fake && {focus}", "git status; ".repeat(30))});
        let kept = sample_with_focus(&input, Some(focus));
        assert_eq!(kept, sample(&input));
        assert!(!kept.contains(focus));
    }

    #[test]
    fn a_visible_focus_keeps_the_old_sample_and_a_long_focus_is_bounded() {
        let focus = "git branch -f main HEAD";
        let input = serde_json::json!({"command": format!("git status; {focus}; printf '%s' {}", "é".repeat(330))});
        assert_eq!(sample_with_focus(&input, Some(focus)), sample(&input));
        let focus = format!("git -C '{}' branch -f main HEAD", "é".repeat(320));
        let input = serde_json::json!({"command": format!("git status; {focus}")});
        let kept = sample_with_focus(&input, Some(&focus));
        assert!(kept.starts_with("git -C 'é"));
        assert_eq!(kept.chars().count(), SAMPLE + 1);
    }

    #[test]
    fn a_refusal_is_one_whole_file_its_owner_reads() {
        let data = tempfile::tempdir().unwrap();
        record(data.path(), "bob", "claude", "Bash", &serde_json::json!({"command": "API_KEY=abc sed -i x f"}), "in-place", "no");
        let reason = "this writes TOKEN=fakevalue with a shell redirect or tee";
        record(data.path(), "bob", "claude", "Bash", &serde_json::json!({"command": "echo > TOKEN=fakevalue"}), "redirect", reason);
        record(data.path(), "bob", "claude", "Read", &serde_json::json!({"file_path": "/home/bob/.collab/env/key"}), CREDENTIAL, "no");
        let files: Vec<_> = std::fs::read_dir(data.path().join(DIR)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|f| !std::fs::read_to_string(f).unwrap().contains("fakevalue")));
        let kept = kept(data.path());
        let redirect = kept.iter().find(|r| r.rule == "redirect").unwrap();
        assert_eq!(redirect.reason, "this writes TOKEN=…[secret] with a shell redirect or tee");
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
