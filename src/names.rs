//! Names used by the CLI, project paths and the group.

/// The author of the messages collab writes itself.
pub const SYSTEM: &str = "collab";

pub const LOCK_NAME_ERROR: &str = "Lock name must have 1 to 64 characters: letters (A–Z, a–z), digits, '.', '_' or '-'.";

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
