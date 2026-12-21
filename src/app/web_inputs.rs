//! Inputs common to the source build and the Web package selector.

use sha2::{Digest, Sha256};

pub const FILES: &[&str] = &["build.rs", "Cargo.toml", "Cargo.lock", "web/src/tsp/role-prefixes.txt"];
pub const SOURCE: &str = "src";
// Rust embeds this logo and web/src/tsp/theme.css for display only.
pub const LOGO: &str = "src/app/logo.svg";

pub fn identity<'a>(entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut entries: Vec<_> = entries.into_iter().filter(|(path, _)| *path != LOGO).collect();
    entries.sort_unstable();
    let mut hash = Sha256::new();
    for (path, blob) in entries {
        hash.update(path);
        hash.update(b"\0");
        hash.update(blob);
        hash.update(b"\0");
    }
    format!("{:x}", hash.finalize())
}
