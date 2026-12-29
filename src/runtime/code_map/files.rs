//! Read the disk state of files that Git lists and the member can read.

use std::io::Read;
use std::path::{Component, Path};
use std::time::Duration;

use crate::platform::confined::{self, Root};
use crate::rules::CodeReads;
use crate::runtime::hub::git_bytes_within;

const PATH_BYTES: u64 = 16 << 20;
const FILE_BYTES: usize = 4 << 20;

pub(super) struct Tree<'a> {
    root: &'a Path,
    pinned: Root,
    rules: CodeReads<'a>,
    paths: Vec<u8>,
    #[cfg(test)]
    pub(super) opens: std::cell::RefCell<Vec<String>>,
}

impl<'a> Tree<'a> {
    pub(super) fn read(root: &'a Path, data: &'a Path, time: Duration, stopped: &dyn Fn() -> bool) -> Option<Self> {
        if stopped() {
            return None;
        }
        let rules = CodeReads::new(data)?;
        let pinned = Root::new(root).ok()?;
        let paths = git_bytes_within(
            root,
            &["-c", "core.fsmonitor=false", "--no-optional-locks", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            PATH_BYTES,
            time,
            stopped,
        )?;
        Some(Self {
            root,
            pinned,
            rules,
            paths,
            #[cfg(test)]
            opens: Default::default(),
        })
    }

    pub(super) fn paths(&self) -> Vec<&str> {
        let mut paths: Vec<_> = self
            .paths
            .split(|b| *b == 0)
            .filter_map(|path| std::str::from_utf8(path).ok())
            .filter(|p| !p.is_empty() && !p.chars().any(char::is_control))
            .collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    pub(super) fn text(&self, path: &str, stopped: &dyn Fn() -> bool) -> Option<String> {
        if stopped() || !self.rules.allows(self.root, Path::new(path)) {
            return None;
        }
        #[cfg(test)]
        self.opens.borrow_mut().push(path.to_owned());
        let (real, file) = self.pinned.regular(Path::new(path)).ok()?;
        if real != crate::platform::paths::plain(self.root.join(path)) || file.metadata().ok()?.len() > FILE_BYTES as u64 {
            return None;
        }
        let mut data = Vec::new();
        let mut buffer = [0; 32 << 10];
        let mut file = confined::readable(file).ok()?;
        loop {
            if stopped() {
                return None;
            }
            let n = file.read(&mut buffer).ok()?;
            if n == 0 {
                return String::from_utf8(data).ok();
            }
            if data.len() + n > FILE_BYTES || buffer[..n].contains(&0) {
                return None;
            }
            data.extend_from_slice(&buffer[..n]);
        }
    }

    pub(super) fn relative(&self, input: &str) -> Option<String> {
        let input = crate::platform::paths::plain(input.into());
        let relative = if input.is_absolute() { input.strip_prefix(crate::platform::paths::plain(self.root.into())).ok()? } else { &input };
        let mut components = Vec::new();
        for c in relative.components() {
            match c {
                Component::CurDir => {}
                Component::Normal(p) => components.push(p.to_str()?),
                _ => return None,
            }
        }
        Some(components.join("/"))
    }
}
