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

//! The skills an OpenAI member is told of: the user's `~/.claude/skills` and the project's
//! `.claude/skills`, each a directory with a SKILL.md. Its instructions
//! get each skill's name, description and file; the member reads the
//! file with the shell when its work needs it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The most of a SKILL.md read for its frontmatter, in bytes.
const HEAD_MAX: u64 = 4096;
/// The most of a description told, in bytes: codex's is 1024 characters
/// (ext/skills render.rs); a member's window is smaller.
const DESCRIPTION_MAX: usize = 512;
/// The most of the text told, in bytes, its intro and the count of the
/// skills left out (per directory) with it.
const LIST_MAX: usize = 4096;

pub(in crate::harness) const INTRO: &str = "Skills: a skill is a file of instructions for one type of work. When your work is that type, read the skill's file with the shell before you start. Then obey it. The rules of collab and of AGENTS.md apply first. If the skill names a tool that you do not have, do the same work with the shell.";

pub(crate) fn valid_name(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

pub(in crate::harness) struct Catalog {
    bases: Vec<&'static str>,
    found: BTreeMap<String, (Option<String>, PathBuf, usize)>,
}

/// The skills under `home`'s `.claude/skills` and the project's (its
/// worktree `dir`'s, else the main checkout `root`'s), as the
/// instructions tell them: sorted by name, so the same files make the
/// same bytes. A project skill hides the user's of the same name. None
/// when there is no skill; a missing or unreadable directory or file
/// adds nothing.
pub fn list(home: Option<&Path>, dir: &Path, root: &Path) -> Option<String> {
    discover(home, dir, root).prompt()
}

pub(in crate::harness) fn discover(home: Option<&Path>, dir: &Path, root: &Path) -> Catalog {
    // each directory, with a short name for the count of the skills left
    // out: a long path must not take the room
    let user = home.map(|h| (h.join(".claude/skills"), "~/.claude/skills"));
    let project = [(dir, ".claude/skills"), (root, "the main checkout's .claude/skills")]
        .into_iter()
        .map(|(d, name)| (d.join(".claude/skills"), name))
        .find(|(p, _)| p.is_dir());
    let bases: Vec<(PathBuf, &str)> = user.into_iter().chain(project).collect();
    let mut found = BTreeMap::new();
    for (at, (base, _)) in bases.iter().enumerate() {
        let Ok(entries) = std::fs::read_dir(base) else { continue };
        for entry in entries.flatten() {
            let file = entry.path().join("SKILL.md");
            if let Some((name, description)) = read(&file, &entry.file_name().to_string_lossy()) {
                found.insert(name, (description, file, at));
            }
        }
    }
    Catalog { bases: bases.into_iter().map(|(_, name)| name).collect(), found }
}

impl Catalog {
    pub(in crate::harness) fn names(&self) -> Vec<(String, String)> {
        self.found
            .iter()
            .filter(|(name, _)| valid_name(name))
            .map(|(name, (description, _, _))| (name.clone(), description.clone().unwrap_or_default()))
            .collect()
    }

    pub(in crate::harness) fn prompt(&self) -> Option<String> {
        let Self { bases, found } = self;
        if found.is_empty() {
            return None;
        }
        let more = |left: &[usize], out: &mut String| {
            for (n, name) in left.iter().zip(bases).filter(|(n, _)| **n > 0) {
                let _ = write!(out, "\n{n} more {} in {name}.", if *n == 1 { "skill is" } else { "skills are" });
            }
        };
        let mut left = vec![0; bases.len()];
        for (_, _, at) in found.values() {
            left[*at] += 1;
        }
        // the most skills, in name order, whose text with the count of the
        // rest is within the limit, in one pass
        let (mut out, mut line, mut rest) = (String::from(INTRO), String::new(), String::new());
        for (name, (description, file, at)) in found {
            line.clear();
            let _ = match description {
                Some(d) => write!(line, "\n- {name}: {d} ({})", file.display()),
                None => write!(line, "\n- {name} ({})", file.display()),
            };
            left[*at] -= 1;
            rest.clear();
            more(&left, &mut rest);
            if out.len() + line.len() + rest.len() > LIST_MAX {
                left[*at] += 1;
                break;
            }
            out.push_str(&line);
        }
        more(&left, &mut out);
        Some(out)
    }
}

/// The name and description in the frontmatter of the SKILL.md at
/// `file`; the name is its directory's, `dir_name`, when it has none.
/// None for no file, no closed frontmatter, neither field, or
/// `disable-model-invocation: true` (the user starts those by hand).
/// A description it cannot read is None: the skill shows with no
/// description.
fn read(file: &Path, dir_name: &str) -> Option<(String, Option<String>)> {
    // a FIFO with no writer would block the open
    let handle = crate::platform::files::open_file(file).ok()?;
    let mut bytes = Vec::new();
    handle.take(HEAD_MAX).read_to_end(&mut bytes).ok()?;
    let valid = std::str::from_utf8(&bytes).map_or_else(|e| e.valid_up_to(), str::len);
    let text = std::str::from_utf8(&bytes[..valid]).ok()?;
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    // each top-level key with its value's first line and the lines under it
    let mut fields: Vec<(&str, &str, Vec<&str>)> = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        if line.starts_with([' ', '\t']) || line.trim().is_empty() {
            if let Some((_, _, under)) = fields.last_mut() {
                under.push(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':')
            && !line.starts_with('#')
        {
            fields.push((key.trim(), value.trim(), Vec::new()));
        }
    }
    if !closed {
        return None;
    }
    let (mut name, mut description) = (None, None);
    for (key, value, under) in &fields {
        match *key {
            "name" => name = scalar(value, under),
            "description" => description = scalar(value, under),
            "disable-model-invocation" if plain(value).eq_ignore_ascii_case("true") => return None,
            _ => {}
        }
    }
    if name.is_none() && description.is_none() {
        return None;
    }
    Some((name.unwrap_or_else(|| dir_name.to_owned()), description.map(cut)))
}

/// A YAML scalar from its first line and the lines under it, on one
/// line: plain, quoted, or a block (`>` or `|`); its lines are joined
/// with a space. None for an empty one or a quote that does not close.
fn scalar(first: &str, under: &[&str]) -> Option<String> {
    let lines = |head: Option<&str>| head.into_iter().chain(under.iter().copied()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let text = match first.chars().next() {
        Some('>' | '|') => lines(None),
        Some(q @ ('"' | '\'')) => {
            // the last quote closes it; only a comment may follow
            let all = lines(Some(first));
            let close = all.rfind(q).filter(|&at| at > 0)?;
            if !plain(&all[close + 1..]).is_empty() {
                return None;
            }
            let inner = &all[1..close];
            match q {
                '\'' => inner.replace("''", "'"),
                _ => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
            }
        }
        _ => under.iter().fold(plain(first).to_owned(), |mut all, l| {
            let l = plain(l);
            if !l.is_empty() {
                all.push(' ');
                all.push_str(l);
            }
            all
        }),
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A plain YAML value's line without its comment: a `#` that starts it
/// or follows a space or tab.
fn plain(line: &str) -> &str {
    let at = line.char_indices().find(|&(i, c)| c == '#' && (i == 0 || line[..i].ends_with([' ', '\t']))).map_or(line.len(), |(i, _)| i);
    line[..at].trim()
}

/// `d` to DESCRIPTION_MAX bytes, cut at a character's start and ended
/// with "…" when it is longer.
fn cut(mut d: String) -> String {
    if d.len() > DESCRIPTION_MAX {
        let mut end = DESCRIPTION_MAX;
        while !d.is_char_boundary(end) {
            end -= 1;
        }
        d.truncate(end);
        d.truncate(d.trim_end().len());
        d.push('…');
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(base: &Path, dir: &str, text: &str) -> PathBuf {
        let at = base.join(".claude/skills").join(dir);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("SKILL.md"), text).unwrap();
        at.join("SKILL.md")
    }

    #[test]
    fn the_list_has_each_skill_by_name_and_a_project_s_hides_the_user_s() {
        let (home, dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (home, dir, root) = (home.path(), dir.path(), root.path());
        assert_eq!(list(Some(home), dir, root), None, "no skill adds nothing");
        let zeta = skill(home, "zeta", "---\nname: zeta\ndescription: Last one.\n---\nbody\n");
        skill(home, "alpha", "---\nname: alpha\ndescription: The user's.\n---\n");
        // the main checkout's holds while the worktree has none
        let main = skill(root, "alpha", "---\nname: alpha\ndescription: The main checkout's.\n---\n");
        let said = list(Some(home), dir, root).unwrap();
        let want = format!("{INTRO}\n- alpha: The main checkout's. ({})\n- zeta: Last one. ({})", main.display(), zeta.display());
        assert_eq!(said, want);
        let own = skill(dir, "alpha", "---\nname: alpha\ndescription: The worktree's.\n---\n");
        assert!(list(Some(home), dir, root).unwrap().contains(&format!("- alpha: The worktree's. ({})", own.display())));
        assert_eq!(discover(Some(home), dir, root).names(), [("alpha".into(), "The worktree's.".into()), ("zeta".into(), "Last one.".into())]);
        // the same files, the same bytes
        assert_eq!(list(Some(home), dir, root), list(Some(home), dir, root));
    }

    #[test]
    fn descriptions_are_read_in_each_form() {
        let home = tempfile::tempdir().unwrap();
        let read_as = |text: &str| {
            let file = skill(home.path(), "s", text);
            read(&file, "s")
        };
        let d = |text: &str| read_as(text).unwrap().1;
        assert_eq!(d("---\nname: s\ndescription: Plain words.\n---\n").as_deref(), Some("Plain words."));
        assert_eq!(d("---\nname: s\ndescription: >\n  Folded\n  lines.\n---\n").as_deref(), Some("Folded lines."));
        assert_eq!(d("---\nname: s\ndescription: |-\n  Kept\n\n  lines.\nother: x\n---\n").as_deref(), Some("Kept lines."));
        assert_eq!(d("---\nname: s\ndescription: \"Say \\\"it\\\": now.\"\n---\n").as_deref(), Some("Say \"it\": now."));
        assert_eq!(d("---\nname: s\ndescription: 'It''s here.'\n---\n").as_deref(), Some("It's here."));
        assert_eq!(d("---\nname: s\ndescription: A plain one\n  that runs on.\n---\n").as_deref(), Some("A plain one that runs on."));
        // one it cannot read: the name and file only
        assert_eq!(read_as("---\nname: s\ndescription: \"no close\n---\n"), Some(("s".into(), None)));
        assert_eq!(read_as("---\nname: s\n---\n"), Some(("s".into(), None)));
        // no name: its directory's
        assert_eq!(read_as("---\ndescription: Only this.\n---\n"), Some(("s".into(), Some("Only this.".into()))));
        // not told: the user starts it, or it has nothing to tell
        assert_eq!(read_as("---\nname: s\ndescription: x\ndisable-model-invocation: true\n---\n"), None);
        assert_eq!(read_as("---\nother: x\n---\n"), None);
        assert_eq!(read_as("---\nname: s\ndescription: never closes\n"), None);
        assert_eq!(read_as("# no frontmatter\n"), None);
        assert_eq!(read(&home.path().join("missing/SKILL.md"), "missing"), None);
    }

    #[test]
    fn a_long_description_and_a_long_list_are_cut_and_say_so() {
        let (home, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let long = "é".repeat(DESCRIPTION_MAX);
        let file = skill(home.path(), "s", &format!("---\nname: s\ndescription: a{long}\n---\n"));
        let d = read(&file, "s").unwrap().1.unwrap();
        assert!(d.ends_with('…') && d.len() <= DESCRIPTION_MAX + '…'.len_utf8(), "{}", d.len());
        // 20 skills of ~500 bytes each are over the limit: the rest is counted
        for i in 0..20 {
            skill(home.path(), &format!("k{i:02}"), &format!("---\nname: k{i:02}\ndescription: {}\n---\n", "w ".repeat(240)));
        }
        let said = list(Some(home.path()), dir.path(), dir.path()).unwrap();
        let shown = said.matches("\n- ").count();
        assert!(shown > 0 && shown < 21, "{shown}");
        assert!(said.ends_with(&format!("\n{} more skills are in ~/.claude/skills.", 21 - shown)), "{said}");
        assert!(said.len() <= LIST_MAX, "{}", said.len());
        // one more line would not fit with the count
        let base = home.path().join(".claude/skills");
        let next = "\n- k00: ".len() + 479 + base.join("k00/SKILL.md").display().to_string().len() + 3;
        assert!(said.len() + next > LIST_MAX, "{}", said.len());
    }

    #[test]
    fn long_directories_keep_the_text_within_the_limit() {
        // Use long paths that fit the file system but do not all fit the list.
        let (home, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let deep = |at: &Path| at.join("d".repeat(200)).join("e".repeat(200));
        let (home, dir) = (deep(home.path()), deep(dir.path()));
        for i in 0..8 {
            for (name, root, description) in [(format!("s{i}a"), &home, "User skill"), (format!("s{i}b"), &dir, "Project skill")] {
                skill(root, &name, &format!("---\nname: {name}\ndescription: {description}\n---\n"));
            }
        }
        let other = tempfile::tempdir().unwrap();
        for (worktree, base) in [(dir.as_path(), ".claude/skills"), (other.path(), "the main checkout's .claude/skills")] {
            let said = list(Some(&home), worktree, &dir).unwrap();
            let (user, project) = (said.matches(": User skill (").count(), said.matches(": Project skill (").count());
            assert!(said.len() <= LIST_MAX && (1..8).contains(&user) && (1..8).contains(&project), "{said}");
            assert!(said.ends_with(&format!("\n{} more skills are in ~/.claude/skills.\n{} more skills are in {base}.", 8 - user, 8 - project)), "{said}");
        }
    }

    #[test]
    fn a_comment_is_no_part_of_a_value() {
        let home = tempfile::tempdir().unwrap();
        let read_as = |text: &str| read(&skill(home.path(), "s", text), "s");
        assert_eq!(read_as("---\nname: s\ndescription: x\ndisable-model-invocation: true # manual only\n---\n"), None);
        assert_eq!(read_as("---\nname: s\ndescription: x\ndisable-model-invocation: True\n---\n"), None);
        assert_eq!(
            read_as("---\nname: s # the name\ndescription: Use it. # why\n  Then stop. # end\n---\n"),
            Some(("s".into(), Some("Use it. Then stop.".into())))
        );
        assert_eq!(read_as("---\nname: s\ndescription: \"Keep # this\" # not this\n---\n"), Some(("s".into(), Some("Keep # this".into()))));
        assert_eq!(read_as("---\nname: s\ndescription: C#, not a comment\n---\n"), Some(("s".into(), Some("C#, not a comment".into()))));
    }

    /// A FIFO with no writer neither blocks the read nor is a skill.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_passed_at_once() {
        let home = tempfile::tempdir().unwrap();
        let at = home.path().join(".claude/skills/f");
        std::fs::create_dir_all(&at).unwrap();
        let fifo = std::ffi::CString::new(at.join("SKILL.md").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let home_ = home.path().to_owned();
        std::thread::spawn(move || {
            let _ = tx.send(list(Some(&home_), &home_, &home_));
        });
        let said = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("list blocked on the FIFO");
        assert_eq!(said, None);
    }

    #[test]
    fn a_missing_directory_or_a_file_adds_nothing() {
        let (home, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert_eq!(list(None, dir.path(), dir.path()), None);
        assert_eq!(list(Some(&home.path().join("gone")), dir.path(), dir.path()), None);
        // .claude/skills a file, not a directory
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::fs::write(home.path().join(".claude/skills"), "x").unwrap();
        assert_eq!(list(Some(home.path()), dir.path(), dir.path()), None);
    }

    /// Mode bits make a directory unreadable on Unix only.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_adds_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shut = skill(dir.path(), "s", "---\nname: s\n---\n");
        let skills = shut.parent().unwrap().parent().unwrap();
        std::fs::set_permissions(skills, std::fs::Permissions::from_mode(0o000)).unwrap();
        let said = list(None, dir.path(), dir.path());
        std::fs::set_permissions(skills, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(said, None);
    }
}
