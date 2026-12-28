//! Names used by the CLI, project paths and the group.

/// The author of the messages collab writes itself.
pub const SYSTEM: &str = "collab";

pub const LOCK_NAME_ERROR: &str = "Lock name must have 1 to 64 characters: letters (A–Z, a–z), digits, '.', '_' or '-'.";

pub const VERIFY_USAGE: &str = "Use collab verify [--task ID] -- COMMAND [ARGS ...].";

pub fn valid_lock_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub fn is_name_byte(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-'
}

/// A valid agent name: 1 to 32 of `[a-z0-9_-]`, and not the system's.
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(is_name_byte) && name != SYSTEM && name != "all"
}

/// The author of a message from member `member` of another project:
/// "kite (Paper Kite)". No `valid_name` has its space and parentheses, so it
/// is never the person or a member of this group. The project's name comes
/// from outside: letters and digits of any script stay, and what could end
/// the name or turn the text around becomes `_`.
pub fn foreign_author(member: &str, project: &str) -> String {
    let name: String = project.trim().chars().take(64).map(|c| if c.is_alphanumeric() || " ._-".contains(c) { c } else { '_' }).collect();
    let name = name.trim();
    format!("{member} ({})", if name.is_empty() { "project" } else { name })
}

/// Whether `author` is a member of another project (`foreign_author`).
pub fn is_foreign(author: &str) -> bool {
    author.ends_with(')') && author.contains(" (")
}

#[test]
fn a_foreign_author_is_no_name_of_this_group() {
    let author = foreign_author("kite", "Paper Kite");
    assert_eq!(author, "kite (Paper Kite)");
    assert!(is_foreign(&author) && !valid_name(&author));
    assert_eq!(foreign_author("kite", "Çiçek 7_a.b-c"), "kite (Çiçek 7_a.b-c)");
    assert_eq!(foreign_author("kite", "a) moss [say]\n\u{202e}x"), "kite (a_ moss _say___x)");
    assert_eq!(foreign_author("kite", " \t "), "kite (project)");
    assert_eq!(foreign_author("kite", &"é".repeat(80)), format!("kite ({})", "é".repeat(64)));
    assert!(!is_foreign("kite") && !is_foreign("(recap)") && !is_foreign(SYSTEM));
}
