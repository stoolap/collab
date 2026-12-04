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

//! What `#` in the message line offers: the board's tasks, the
//! repository's pull requests and issues on GitHub, and the group's recent
//! messages. Each is written as the members read it: "task 12", "PR #4",
//! "issue #7", "#2841" (a message: `#N` alone is one in the group).

use std::path::Path;
use std::time::{Duration, Instant};

/// A pull request or an issue, as gh lists it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct GhRef {
    /// "PR" or "issue".
    pub(super) kind: &'static str,
    pub(super) number: u64,
    /// As people read it: "open", "merged", "closed".
    pub(super) state: String,
    pub(super) title: String,
    pub(super) author: String,
    /// When it last changed, in unix seconds.
    pub(super) updated: i64,
}

/// How many of each gh lists.
const LISTED: &str = "50";

/// How long a read list serves before `#` reads it again.
pub(super) const FRESH: Duration = Duration::from_secs(60);

/// The list as read, and whether a read is under way.
#[derive(Default)]
pub(super) struct Cache {
    pub(super) refs: Vec<GhRef>,
    pub(super) read_at: Option<Instant>,
    pub(super) reading: bool,
}

impl Cache {
    /// Whether `#` should read the list again: never read or stale, and no
    /// read under way.
    pub(super) fn wants_read(&self) -> bool {
        !self.reading && self.read_at.is_none_or(|t| t.elapsed() > FRESH)
    }
}

/// The repository's pull requests and issues, newest change first; none
/// without gh, or off GitHub.
pub(super) fn read(root: &Path) -> Vec<GhRef> {
    let mut out = Vec::new();
    for (kind, what) in [("PR", "pr"), ("issue", "issue")] {
        let listed = std::process::Command::new("gh")
            .args([what, "list", "--state", "all", "--limit", LISTED, "--json", "number,title,state,author,updatedAt"])
            .current_dir(root)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        if let Ok(o) = listed
            && o.status.success()
        {
            out.extend(parse(kind, &o.stdout));
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.updated));
    out
}

/// gh's JSON list of one kind.
fn parse(kind: &'static str, json: &[u8]) -> Vec<GhRef> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_slice(json) else { return Vec::new() };
    items
        .iter()
        .filter_map(|i| {
            Some(GhRef {
                kind,
                number: i["number"].as_u64()?,
                state: i["state"].as_str()?.to_lowercase(),
                title: i["title"].as_str()?.to_owned(),
                author: i["author"]["login"].as_str().unwrap_or_default().to_owned(),
                updated: i["updatedAt"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(0, |t| t.timestamp()),
            })
        })
        .collect()
}

/// How long ago `then` was, short: "5m", "3h", "2d".
fn ago(then: i64, now: i64) -> String {
    match (now - then).max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// How many of each group the list shows.
const SHOWN: usize = 8;

/// Whether list item `item` ("task 12", "PR #12", "#12") is number `n`.
pub(super) fn names(item: &str, n: &str) -> bool {
    item.rsplit([' ', '#']).next() == Some(n)
}

/// The list for `typed` (what follows `#`): a number matches by its start,
/// a word by the title, any case. Tasks are (id, state, title), messages
/// (id, who, first line). After "re " a message is nearly always meant:
/// `reply` puts the messages first.
pub(super) fn items(
    typed: &str,
    reply: bool,
    tasks: &[(i64, String, String)],
    gh: &[GhRef],
    messages: &[(i64, String, String)],
    now: i64,
) -> Vec<(String, String)> {
    let low = typed.to_lowercase();
    let hit = |n: String, title: &str| if typed.bytes().all(|b| b.is_ascii_digit()) { n.starts_with(typed) } else { title.to_lowercase().contains(&low) };
    let tasks = tasks.iter().filter(|t| hit(t.0.to_string(), &t.2)).take(SHOWN).map(|(id, state, title)| (format!("task {id}"), format!("{state} · {title}")));
    let gh = gh.iter().filter(|r| hit(r.number.to_string(), &r.title)).take(SHOWN).map(|r| {
        let by = if r.author.is_empty() { String::new() } else { format!(" · @{}", r.author) };
        (format!("{} #{}", r.kind, r.number), format!("{} · {}{by} · {}", r.state, r.title, ago(r.updated, now)))
    });
    let messages: Vec<_> =
        messages.iter().filter(|m| hit(m.0.to_string(), &m.2)).take(SHOWN).map(|(id, who, line)| (format!("#{id}"), format!("@{who} · {line}"))).collect();
    let rest = tasks.chain(gh);
    let mut all: Vec<_> = if reply { messages.into_iter().chain(rest).collect() } else { rest.chain(messages).collect() };
    // a number written whole first: "#13" is #13 before #1364
    all.sort_by_key(|i| !names(&i.0, typed));
    all
}

/// The board's tasks as (id, state, title), from its text: "task 12
/// (@ann, in review by @bob) [part of 3] Title".
pub(super) fn board_tasks(board: &str) -> Vec<(i64, String, String)> {
    board
        .lines()
        .filter_map(|l| {
            let (id, rest) = l.strip_prefix("task ")?.split_once(' ')?;
            let (state, rest) = rest.strip_prefix('(')?.split_once(") ")?;
            let rest = rest.strip_prefix("[part of ").and_then(|r| r.split_once("] ")).map_or(rest, |(_, t)| t);
            Some((id.parse().ok()?, state.to_owned(), rest.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gh_lists_and_the_board() {
        let json = br#"[{"author":{"login":"semihalev"},"number":1364,"state":"MERGED","title":"Read a correlated block's key row","updatedAt":"2026-12-04T15:00:00Z"},{"number":"x"}]"#;
        let prs = parse("PR", json);
        assert_eq!(prs.len(), 1);
        assert_eq!((prs[0].number, prs[0].state.as_str(), prs[0].author.as_str()), (1364, "merged", "semihalev"));
        assert!(parse("PR", b"not json").is_empty());
        let board = "task 279 (open) Publish\ntask 305 (@claude, in review by @alice) [part of 279] Release\npoll 4: which?\n";
        assert_eq!(
            board_tasks(board),
            [(279, "open".to_owned(), "Publish".to_owned()), (305, "@claude, in review by @alice".to_owned(), "Release".to_owned())]
        );
    }

    #[test]
    fn hash_lists_tasks_github_and_messages_and_filters_them() {
        let now = 1_000_000;
        let tasks = [(279, "open".to_owned(), "Publish collab".to_owned())];
        let gh = [
            GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: now - 7200 },
            GhRef { kind: "issue", number: 12, state: "open".into(), title: "Index crash".into(), author: String::new(), updated: now - 30 },
        ];
        let msgs = [(2841, "bob".to_owned(), "the index plan".to_owned())];
        // nothing typed: all, each as it is written
        let all = items("", false, &tasks, &gh, &msgs, now);
        let written: Vec<&str> = all.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(written, ["task 279", "PR #1364", "issue #12", "#2841"]);
        assert_eq!(all[1].1, "merged · Read a key row · @ann · 2h");
        assert_eq!(all[2].1, "open · Index crash · now");
        // after "re ", the messages first
        assert_eq!(items("", true, &tasks, &gh, &msgs, now)[0].0, "#2841");
        // a number by its start, a word by the title in any case
        assert_eq!(items("12", false, &tasks, &gh, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue #12"]);
        assert_eq!(items("INDEX", false, &tasks, &gh, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue #12", "#2841"]);
        assert!(items("zzz", false, &tasks, &gh, &msgs, now).is_empty());
        // a whole number first, whichever group it is in
        let gh13 = [GhRef { kind: "PR", number: 1364, ..gh[0].clone() }, GhRef { kind: "issue", number: 13, ..gh[1].clone() }];
        assert_eq!(items("13", false, &tasks, &gh13, &msgs, now).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["issue #13", "PR #1364"]);
        assert!(names("PR #13", "13") && names("task 13", "13") && names("#13", "13") && !names("#1364", "13"));
    }
}
