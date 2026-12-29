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

//! The person's evidence rules: the file `evidence` in the project's data
//! names what a delivery needs by the paths that it changes, one rule a
//! line: `GLOB: shot`, `GLOB: metric` or `GLOB: $ COMMAND`. They add to the
//! project check and to the task's accept.

use super::*;
use crate::store::{Receipt, ReceiptKind};

const FILE: &str = "evidence";
const GIT_TIME: Duration = Duration::from_secs(10);
/// The most that git may name of the paths of one rule.
const PATH_BYTES: u64 = 16 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Shot,
    Metric,
    /// Its shell line, without the "$ ".
    Command(String),
}

impl Item {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "shot" => Some(Self::Shot),
            "metric" => Some(Self::Metric),
            _ => text.strip_prefix("$ ").map(str::trim).filter(|cmd| !cmd.is_empty()).map(|cmd| Self::Command(cmd.to_owned())),
        }
    }

    /// Whether what meets one of them meets the other.
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Command(a), Self::Command(b)) => same_command(a, b),
            _ => self == other,
        }
    }

    /// The item as a rule, a refusal and the owner's `not needed` name it.
    fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Shot => "shot".into(),
            Self::Metric => "metric".into(),
            Self::Command(cmd) => format!("$ {cmd}").into(),
        }
    }
}

/// Whether the shell lines `a` and `b` run the same words.
pub(super) fn same_command(a: &str, b: &str) -> bool {
    crate::rules::command_words(a) == crate::rules::command_words(b)
}

/// The rules that collab can read, and what is wrong with the other lines.
#[derive(Default)]
struct Rules {
    rules: Vec<(String, Item)>,
    errors: Vec<String>,
}

fn read(data: &Path) -> Rules {
    let text = match project_check::setting(data, FILE) {
        Ok(text) => text.unwrap_or_default(),
        Err(e) => return Rules { rules: Vec::new(), errors: vec![format!("cannot read {FILE}: {e}")] },
    };
    let mut out = Rules::default();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let rule = line.split_once(':').and_then(|(glob, item)| Some((glob.trim(), Item::parse(item.trim())?)));
        match rule {
            Some((glob, item)) if !glob.is_empty() => out.rules.push((glob.to_owned(), item)),
            _ => out.errors.push(format!("{FILE} line {}: write GLOB: shot, GLOB: metric or GLOB: $ COMMAND", i + 1)),
        }
    }
    out
}

/// What `/check` shows of the file: its path, then each rule and each line
/// that collab cannot read. None with no rule.
pub(crate) fn shown(data: &Path) -> Option<(PathBuf, String)> {
    let Rules { rules, errors } = read(data);
    let lines: Vec<String> = rules.iter().map(|(glob, item)| format!("{glob}: {}", item.text())).chain(errors).collect();
    (!lines.is_empty()).then(|| (data.join(FILE), lines.join("\n")))
}

/// The rule command that running `argv` runs, with its rule's line.
pub(super) fn command_of(data: &Path, argv: &[String]) -> Option<(String, String)> {
    read(data).rules.into_iter().find_map(|(glob, item)| match item {
        Item::Command(cmd) if verify::meets(argv, &cmd) => Some((format!("{glob}: $ {cmd}"), cmd)),
        _ => None,
    })
}

/// An item that the changed paths need, and the globs that ask for it.
#[derive(Debug, PartialEq)]
pub(super) struct Need {
    pub item: Item,
    globs: String,
}

impl Need {
    /// The rule as a receipt names it: "web/**, docs/**: shot".
    pub(super) fn rule(&self) -> String {
        format!("{}: {}", self.globs, self.item.text())
    }

    /// The row that says why the owner gave no evidence for it.
    pub(super) fn not_needed(&self, reason: &str, owner: &str) -> Receipt {
        let (kind, what) = match &self.item {
            Item::Shot => (ReceiptKind::Shot, String::new()),
            Item::Metric => (ReceiptKind::Metric, String::new()),
            Item::Command(cmd) => (ReceiptKind::Command, cmd.clone()),
        };
        Receipt::not_needed(kind, what, reason, owner, self.rule())
    }
}

/// What `commit` needs for the paths that it changes since it left the main
/// checkout's commit `base`, and a receipt row for each rule that collab
/// could not use. `quick`: a quick task needs commands only.
pub(super) fn needs(root: &Path, data: &Path, base: &str, commit: &str, quick: bool, stop: &dyn Fn() -> bool) -> (Vec<Need>, Vec<Receipt>) {
    let Rules { rules, mut errors } = read(data);
    let mut needs: Vec<Need> = Vec::new();
    let range = format!("{base}...{commit}");
    for (glob, item) in rules {
        if quick && !matches!(item, Item::Command(_)) {
            continue;
        }
        // no rename: a file that moved out of the glob is a change in it
        let args = ["diff", "--name-only", "--no-renames", &range, "--", &format!(":(top,glob){glob}")];
        match hub::git_text_within(root, &args, PATH_BYTES, GIT_TIME, stop) {
            Some(paths) if paths.is_empty() => {}
            Some(_) => match needs.iter_mut().find(|need| need.item.same(&item)) {
                Some(need) if need.globs.split(", ").any(|g| g == glob) => {}
                Some(need) => _ = write!(need.globs, ", {glob}"),
                None => needs.push(Need { item, globs: glob }),
            },
            None => errors.push(format!("git could not match {glob}: {}", item.text())),
        }
    }
    (needs, errors.iter().map(|why| Receipt::bad_rule(why)).collect())
}

/// The reason that the owner's note gives on a line of its own for no
/// `item`: `not needed: shot: REASON`.
pub(super) fn reason<'a>(note: &'a str, item: &Item) -> Option<&'a str> {
    note.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("not needed:")?.trim_start();
        let reason = rest.strip_prefix(item.text().as_ref())?.trim_start().strip_prefix(':')?.trim();
        (!reason.is_empty()).then_some(reason)
    })
}

/// Why `done` of task `id` is refused: what is missing and what its owner
/// can do.
pub(super) fn refusal(id: i64, missing: &[Need]) -> String {
    let mut out = format!("task {id} changes paths that need evidence by the person's rules:");
    for need in missing {
        let _ = write!(out, "\n- {}. ", need.rule());
        let _ = match &need.item {
            Item::Shot => write!(out, "Call done again with shot, a png in your worktree."),
            Item::Metric => write!(out, "Record it with metric on task {id}."),
            Item::Command(cmd) => write!(out, "Run `collab verify -- {}` at this commit.", verify::call(cmd)),
        };
    }
    if let Some(need) = missing.first() {
        let _ = write!(out, "\nIf one is not needed, put `not needed: {}: REASON` on its own line in the note. The reviewer decides.", need.item.text());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), text).unwrap();
        dir
    }

    #[test]
    fn a_line_is_a_glob_and_one_item() {
        let dir = data("# for the screen\n\n web/** : shot\nsrc/*.rs:metric\n**/*.sh: $ sh -n run.sh | cat: x\nweb/**\n: shot\nweb/**: picture\nweb/**: $ \n");
        let got = read(dir.path());
        let rule = |glob: &str, item| (glob.to_owned(), item);
        assert_eq!(got.rules, [rule("web/**", Item::Shot), rule("src/*.rs", Item::Metric), rule("**/*.sh", Item::Command("sh -n run.sh | cat: x".into()))]);
        let at: Vec<&str> = got.errors.iter().map(|e| e.split_once(": ").unwrap().0).collect();
        assert_eq!(at, ["evidence line 6", "evidence line 7", "evidence line 8", "evidence line 9"]);
        let (path, text) = shown(dir.path()).unwrap();
        assert_eq!(path, dir.path().join(FILE));
        assert!(text.starts_with("web/**: shot\nsrc/*.rs: metric\n**/*.sh: $ sh -n run.sh | cat: x\nevidence line 6: write GLOB"), "{text}");
        assert!(shown(data("\n# nothing yet\n").path()).is_none());
        assert!(shown(tempfile::tempdir().unwrap().path()).is_none());
    }

    #[test]
    fn a_reason_names_its_item() {
        let cmd = Item::Command("sh web/check.sh".into());
        let note = "Fixed a comment.\nnot needed: shot: only a comment changed\n not needed: $ sh web/check.sh:  it reads no comment ";
        assert_eq!(reason(note, &Item::Shot), Some("only a comment changed"));
        assert_eq!(reason(note, &cmd), Some("it reads no comment"));
        assert_eq!(reason(note, &Item::Metric), None);
        for note in ["not needed: shot", "not needed: shot: ", "not needed: only a comment", "a shot is not needed: shot: x", "not needed: shots: x"] {
            assert_eq!(reason(note, &Item::Shot), None, "{note}");
        }
    }

    #[test]
    fn a_refusal_names_each_item_once() {
        let need = |item, globs: &str| Need { item, globs: globs.into() };
        let missing = [need(Item::Command("sh a.sh && sh 'b c.sh'".into()), "web/**"), need(Item::Shot, "web/**, docs/**"), need(Item::Metric, "src/**")];
        assert_eq!(
            refusal(42, &missing),
            "task 42 changes paths that need evidence by the person's rules:\n\
             - web/**: $ sh a.sh && sh 'b c.sh'. Run `collab verify -- sh -c 'sh a.sh && sh '\\''b c.sh'\\'''` at this commit.\n\
             - web/**, docs/**: shot. Call done again with shot, a png in your worktree.\n\
             - src/**: metric. Record it with metric on task 42.\n\
             If one is not needed, put `not needed: $ sh a.sh && sh 'b c.sh': REASON` on its own line in the note. The reviewer decides."
        );
    }
}
