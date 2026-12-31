use std::path::{Component, Path, PathBuf};

/// Why an edit of a file in collab's data `data` is refused: its rules,
/// check, allowed calls and database are the person's, and another
/// member's worktree is that member's; member `name` at `cwd` changes only
/// what is in its own worktree there (with no name, a hook of an older
/// collab, the tree `cwd` is in). None for a call that edits no file in it.
/// Codex's `apply_patch` edits every file its patch names.
pub(super) fn closed(data: &Path, name: Option<&str>, cwd: &Path, tool: &str, input: &serde_json::Value) -> Option<String> {
    let read = match tool {
        "Read" => input["file_path"].as_str(),
        "Grep" | "Glob" => input["path"].as_str(),
        _ => None,
    };
    if let Some(settings) = read.and_then(|p| private_settings(data, &cwd.join(p))) {
        return Some(settings.message(false));
    }
    // Grep reads every file under its path; Glob names them only. A link
    // is followed: one call of a tool can afford it
    if tool != "Glob"
        && let Some(at) = read.map(|p| cwd.join(p))
    {
        let creds = credentials(data);
        let reaches = |deep| credential(&creds, &at, deep) || real(&at, 0).is_some_and(|r| credential(&creds, &r, deep));
        if reaches(false) {
            return Some(CREDENTIALS.into());
        }
        if environ(&at, None) {
            return Some(ENVIRON.into());
        }
        if tool == "Grep" && reaches(true) {
            return Some(format!("Grep reads {HOLDS_CREDENTIALS}"));
        }
    }
    let paths = match tool {
        "Edit" | "Write" | "MultiEdit" => vec![input["file_path"].as_str()?],
        "NotebookEdit" => vec![input["notebook_path"].as_str()?],
        "apply_patch" => patched(input["command"].as_str()?),
        "move_lines" | "mcp__collab__move_lines" => vec![input["source"].as_str()?, input["target"].as_str()?],
        _ => return None,
    };
    let own = own_tree(data, name, cwd);
    let creds = credentials(data);
    let at = paths.into_iter().map(|p| cwd.join(p)).find(|at| shut_with(data, own.as_deref(), at, |path| creds.iter().any(|c| protected_under(path, c))))?;
    Some(not_yours(&at))
}

fn not_yours(at: &Path) -> String {
    format!("{} is collab's, not yours to change: post what should change in it, or ask the person", lexical(at).display())
}

/// The files in collab's data that are the person's to change: a Claude
/// Code member's Edit or Write of one is asked of the person, not refused.
/// `env/` is not one of them: a key in it would show on the card.
const PERSON_FILES: [&str; 8] = ["check", "check-timeout", "evidence", "build-dir", "rules", "roles", "allowed", "DESIGN.md"];

/// Whether a path's part names one of `PERSON_FILES` or a trust record:
/// what a write to a path that collab cannot resolve may reach.
pub(super) fn collab_name(part: &str) -> bool {
    PERSON_FILES.contains(&part)
        || matches!(part, crate::platform::paths::MAIN_FLOW_FILE | "main-flow.new")
        || part == crate::trust::FILE
        || part == crate::trust::PENDING_FILE
}

/// What a refusal of a shell write to one of `PERSON_FILES` adds, for a
/// Claude Code member: the edit tools ask the person.
pub(super) const ASK_HINT: &str = ". To change it, use your Edit or Write tool: collab asks the person";

/// Whether `at`, as the file system has it, is one of `PERSON_FILES` in
/// collab's data `data`: a link to the database is not.
pub(super) fn person_file(data: &Path, at: &Path) -> bool {
    let data = real(data, 0).unwrap_or_else(|| data.to_path_buf());
    let at = real(at, 0).unwrap_or_else(|| lexical(at));
    PERSON_FILES.iter().map(|f| data.join(f)).any(|f| under(&at, &f) && under(&f, &at))
}

/// Why member `name`'s Edit, Write, MultiEdit or NotebookEdit in `cwd` is
/// asked of the person, not refused: the file it edits is collab's and one
/// of `PERSON_FILES`. None for any other call; `refusal` then says whether
/// it runs. The person's yes allows that one call.
pub fn asked(data: &Path, name: Option<&str>, cwd: &Path, tool: &str, input: &serde_json::Value) -> Option<String> {
    let path = match tool {
        "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str()?,
        "NotebookEdit" => input["notebook_path"].as_str()?,
        _ => return None,
    };
    // only a path named as one of them is: a link by another name to one
    // is refused (`closed`), and no other edit pays for the file system
    if !Path::new(path).file_name().is_some_and(|n| PERSON_FILES.iter().any(|f| n == *f)) {
        return None;
    }
    let at = cwd.join(path);
    (shut(data, own_tree(data, name, cwd).as_deref(), &at) && person_file(data, &at)).then(|| not_yours(&at))
}

/// The files a Codex patch adds, updates, deletes or moves one to.
pub(super) fn patched(patch: &str) -> Vec<&str> {
    let heads = ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "];
    let mut hunk = false;
    patch
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("@@") {
                hunk = true;
            }
            // Inside a hunk a single leading space marks a context line.
            if hunk && line.starts_with(' ') && !line.starts_with("  ") {
                return None;
            }
            let path = heads.iter().find_map(|h| trimmed.strip_prefix(h))?;
            hunk = false;
            Some(path.trim())
        })
        .collect()
}

/// Member `name`'s worktree in collab's data `data`; with no name, a hook
/// of an older collab, the tree `cwd` is in.
pub(super) fn own_tree(data: &Path, name: Option<&str>, cwd: &Path) -> Option<PathBuf> {
    let trees = data.join("worktrees");
    match name {
        Some(n) => Some(trees.join(n)),
        None => cwd.strip_prefix(&trees).ok().and_then(|r| r.components().next()).map(|c| trees.join(c)),
    }
}

/// Whether `at` is `base` or under it; on Windows in any letter case, as
/// NTFS takes a path (/c/users/u is C:\Users\u).
pub(super) fn under(at: &Path, base: &Path) -> bool {
    if cfg!(windows) {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        low(at).starts_with(low(base))
    } else {
        at.starts_with(base)
    }
}

/// Compare only for denial. A case variant can name the same protected
/// path on a case-insensitive volume. It does not grant worktree access.
fn protected_under(at: &Path, base: &Path) -> bool {
    let mut parts = at.components();
    base.components().all(|b| parts.next().is_some_and(|a| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))) || cfg!(windows) && under(at, base)
}

pub(super) fn mcp_settings_message() -> String {
    "Only the person can change MCP servers. Ask them to use collab mcp-server in their terminal.".into()
}

fn mcp_private_message() -> String {
    "MCP settings are private. Use collab mcp-server list to see the configured server names and hosts.".into()
}

fn mcp_settings_path(at: &Path) -> bool {
    // Ordinary tool paths never need to look up the person's settings directory.
    at.components().any(|part| part.as_os_str().eq_ignore_ascii_case(crate::settings_paths::MCP))
        && crate::settings_paths::mcp_directory().is_ok_and(|dir| protected_under(at, &dir) || real(&dir, 0).is_some_and(|dir| protected_under(at, &dir)))
}

#[derive(Clone, Copy)]
pub(super) enum PrivateSettings {
    Mcp,
    Trust,
}

impl PrivateSettings {
    pub(super) fn message(self, write: bool) -> String {
        match self {
            Self::Mcp if write => mcp_settings_message(),
            Self::Mcp => mcp_private_message(),
            Self::Trust => "Only the person can access repository trust records. Restart collab to review repository trust.".into(),
        }
    }
}

pub(super) fn private_settings(data: &Path, at: &Path) -> Option<PrivateSettings> {
    let read = |path: &Path| {
        if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(crate::trust::FILE) || name.eq_ignore_ascii_case(crate::trust::PENDING_FILE))
            && let Some(parent) = path.parent()
            && (parent == data || real(data, 0).is_some_and(|dir| parent == dir || cfg!(windows) && under(parent, &dir) && under(&dir, parent)))
        {
            return Some(PrivateSettings::Trust);
        }
        mcp_settings_path(path).then_some(PrivateSettings::Mcp)
    };
    read(&lexical(at)).or_else(|| real(at, 0).and_then(|path| read(&path)))
}

/// Whether glob `pattern` in directory `dir` names a trust record of `data`.
pub(super) fn trust_glob(data: &Path, dir: &Path, pattern: &str) -> bool {
    credential_glob(&[data.join(crate::trust::FILE), data.join(crate::trust::PENDING_FILE)], dir, pattern, false)
}

pub(super) const CREDENTIALS: &str = "Only the person can read collab's credentials. Ask the person for what you need from them.";

const ENVIRON: &str = "The environment of another process can hold collab's credentials. Only the person can read it. You can read /proc/self/environ.";

/// Whether `at`, with glob `pattern` in it, is the environment of a process
/// that is not the reader itself, as Linux shows it: /proc/1234/environ.
pub(super) fn environ(at: &Path, pattern: Option<&str>) -> bool {
    let at = lexical(&at.join(pattern.unwrap_or_default()));
    let mut parts = at.iter().skip(1).map(|part| part.to_str().unwrap_or_default());
    let mut is = |name: &str| parts.next().is_some_and(|part| glob(part, name));
    if !is("proc") {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    match rest[..] {
        [process, file] => !matches!(process, "self" | "thread-self") && glob(file, "environ"),
        [process, task, _, file] => process != "self" && glob(task, "task") && glob(file, "environ"),
        _ => false,
    }
}

/// `CREDENTIALS` for word `t` of `command`: names `t` when it is a path
/// pattern that is safe to show. It is not when it holds more than path and
/// pattern characters or a run as long as a key, or when `command`, masked,
/// does not show it as written (a secret, or a variable's value put in).
pub(super) fn credentials_refusal(command: &str, t: &str) -> String {
    if t.ends_with("environ") {
        return ENVIRON.into();
    }
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let safe = t.contains(['*', '?', '['])
        && t.len() <= 120
        && t.chars().all(|c| word(c) || "/.~*?[]{},$".contains(c))
        && t.split(|c| !word(c)).all(|run| run.len() < 20)
        && super::refusals::mask(command).contains(t);
    if safe { format!("{CREDENTIALS} The pattern `{t}` can match them. Name each file, do not use a pattern.") } else { CREDENTIALS.into() }
}

/// The end of the refusal of a recursive read whose directory holds a
/// credential: that member searches, so it names a smaller directory
pub(super) const HOLDS_CREDENTIALS: &str = "a directory that holds collab's credentials. Only the person can read them. Name a directory below it.";

/// The names `credentials` are kept under: the members' env files in the
/// data, then the OpenAI key, the sign-in and the MCP servers' settings
/// and tokens, and the Others endpoints in collab's home.
pub(super) const CREDENTIAL_NAMES: [&str; 5] =
    ["env", crate::settings_paths::OPENAI_API_KEY, crate::settings_paths::OPENAI_LOGIN, crate::settings_paths::MCP, crate::settings_paths::OTHER_ENDPOINTS];

/// Where collab keeps credentials, for the data `data`.
pub(super) fn credentials(data: &Path) -> Vec<PathBuf> {
    let [env, in_home @ ..] = CREDENTIAL_NAMES;
    let mut out = vec![data.join(env)];
    if let Ok(home) = crate::platform::paths::collab_home() {
        out.extend(in_home.map(|f| home.join(f)));
    }
    out
}

/// Whether `at`, as written, is one of `creds` or in one; for a
/// `recursive` read, also one that holds one. A shell command is judged
/// as written, at no file system cost per word: a link to a credential
/// is made only by a call that names it (`ln`), which this refuses.
pub(super) fn credential(creds: &[PathBuf], at: &Path, recursive: bool) -> bool {
    let at = lexical(at);
    creds.iter().any(|c| protected_under(&at, c) || (recursive && protected_under(c, &at)))
}

/// Whether a relative glob `pattern` in directory `dir`
/// reaches one of `creds`: names it, or, for a `recursive` read, one that
/// holds it. `~/tern-*` reaches no `~/.collab`.
pub(super) fn credential_glob(creds: &[PathBuf], dir: &Path, pattern: &str, recursive: bool) -> bool {
    fn reaches(pattern: &[&str], path: &[Component<'_>], recursive: bool) -> bool {
        // Index i marks a match through the first i path components.
        let mut matched = vec![false; path.len() + 1];
        matched[0] = true;
        for &part in pattern {
            if matched[path.len()] {
                return true;
            }
            if part == "**" {
                // Keep zero-directory matches. Walk forward to extend a match.
                for (i, name) in path.iter().enumerate() {
                    matched[i + 1] |= matched[i] && name.as_os_str().to_str().is_some_and(|n| !n.starts_with('.'));
                }
            } else {
                for (i, name) in path.iter().enumerate().rev() {
                    matched[i + 1] = matched[i] && name.as_os_str().to_str().is_some_and(|n| glob(part, n));
                }
                matched[0] = false;
            }
        }
        matched[path.len()] || recursive && matched.contains(&true)
    }
    let mut dir = lexical(dir);
    let mut parts: Vec<_> = Vec::new();
    for part in pattern.split('/').filter(|p| !p.is_empty() && *p != ".") {
        // w*/../env is env
        if part != ".." {
            parts.push(part);
        } else if parts.pop().is_none() {
            dir.pop();
        }
    }
    let pattern = parts;
    credential(creds, &dir, false)
        || creds.iter().any(|c| protected_under(c, &dir) && reaches(&pattern, &c.components().skip(dir.components().count()).collect::<Vec<_>>(), recursive))
}

/// Stands in a pattern for what the shell puts in and collab cannot tell
/// (an unknown variable, a `$(…)`): `*` that matches a leading dot too.
pub(super) const ANY: char = '\u{1}';

/// Whether shell glob `pattern` matches file name `name`: `*` and `?` as
/// the shell has them, a `[class]` as any one character, and no leading
/// dot matched by a wildcard but `ANY`.
fn glob(pattern: &str, name: &str) -> bool {
    fn from(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((&('*' | ANY), rest)) => (0..=n.len()).any(|i| from(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && from(rest, &n[1..]),
            Some(('[', rest)) if rest.contains(&']') => {
                let end = rest.iter().position(|c| *c == ']').unwrap_or_default();
                !n.is_empty() && from(&rest[end + 1..], &n[1..])
            }
            Some(('\\', [c, rest @ ..])) | Some((c, rest)) => n.first().is_some_and(|n| n.eq_ignore_ascii_case(c)) && from(rest, &n[1..]),
        }
    }
    if name.starts_with('.') && !pattern.starts_with(['.', ANY]) {
        return false;
    }
    from(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

/// Whether path `at`, as given (../ and all), is collab's or another
/// member's: in the data `data`, past the member's own tree `own`; as
/// written, or as the file system has it, so a symlink in its own tree to
/// past it (`ln -s ../.. up`) does not open the rest. Each
/// starts from `at` as given: after a symlink, its ../ is the file
/// system's. A path whose links this cannot follow (a loop)
/// is shut when it is in the data as written.
pub(super) fn shut(data: &Path, own: Option<&Path>, at: &Path) -> bool {
    shut_with(data, own, at, |_| false)
}

fn shut_with(data: &Path, own: Option<&Path>, at: &Path, denied: impl Fn(&Path) -> bool) -> bool {
    let shut_in = |at: &Path, data: &Path, own: Option<&Path>| under(at, data) && !own.is_some_and(|o| under(at, o));
    let written = lexical(at);
    if shut_in(&written, data, own) || denied(&written) || mcp_settings_path(&written) {
        return true;
    }
    match real(at, 0) {
        Some(r) => {
            shut_in(&r, &real(data, 0).unwrap_or_else(|| data.to_path_buf()), own.and_then(|o| real(o, 0)).as_deref()) || denied(&r) || mcp_settings_path(&r)
        }
        None => under(&written, data),
    }
}

/// Whether an edit is both written under `tree` and stays there after links.
pub(crate) fn in_tree(tree: &Path, at: &Path) -> bool {
    under(&lexical(at), &lexical(tree)) && real(at, 0).zip(real(tree, 0)).is_some_and(|(at, tree)| under(&at, &tree))
}

/// `at` as the file system has it: its deepest part that is there with
/// its symlinks followed, the rest as written (the file need not exist);
/// a symlink whose target is not there yet (a write makes it) is followed
/// too. None past 40 links, as a loop is.
pub(super) fn real(at: &Path, links: u32) -> Option<PathBuf> {
    let parts: Vec<Component> = at.components().collect();
    for n in (1..=parts.len()).rev() {
        let base: PathBuf = parts[..n].iter().collect();
        let rest: PathBuf = parts[n..].iter().collect();
        if let Ok(r) = std::fs::canonicalize(&base) {
            // a ../ past a part not there may climb back to a link
            return if parts[n..].contains(&Component::ParentDir) { real(&lexical(&r.join(rest)), links) } else { Some(r.join(rest)) };
        }
        if let Ok(to) = std::fs::read_link(&base) {
            if links >= 40 {
                return None;
            }
            return real(&base.parent().unwrap_or(&base).join(to).join(rest), links + 1);
        }
    }
    Some(at.to_path_buf())
}

/// `path` from `cwd` as written, ../ and all: the file need not exist yet.
pub(super) fn resolve(cwd: &Path, path: &str) -> PathBuf {
    lexical(&cwd.join(path))
}

/// `path` with its ../ and ./ taken as written.
pub(super) fn lexical(path: &Path) -> PathBuf {
    let mut at = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                at.pop();
            }
            Component::CurDir => {}
            c => at.push(c),
        }
    }
    at
}
