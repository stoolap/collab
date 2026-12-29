//! Source spans for read-only code navigation.

use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

mod files;
mod links;
mod reply;
pub mod rust;
mod search;
#[cfg(test)]
mod tests;

pub(crate) const NO_MATCH: &str = "No strong match. Add a name or a path.";

pub(crate) enum Question<'a> {
    Name(&'a [String]),
    Path(&'a str),
    Body(&'a str, &'a str),
}

impl<'a> Question<'a> {
    pub(crate) fn of(words: &'a [String]) -> Self {
        fn path(w: &str) -> bool {
            w.contains(['/', '\\']) || Path::new(w).extension().is_some()
        }
        if let [one] = words {
            let drive = usize::from(one.as_bytes().get(1) == Some(&b':')) * 2;
            if let Some((p, name)) = one[drive..].split_once(':').map(|(p, name)| (&one[..drive + p.len()], name))
                && path(p)
                && !name.is_empty()
                && !name.contains(['/', '\\'])
            {
                return Self::Body(p, name);
            }
            if path(one) {
                return Self::Path(one);
            }
        }
        Self::Name(words)
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Name(_) => "name",
            Self::Path(_) => "path",
            Self::Body(..) => "body",
        }
    }
}

pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) words_only: bool,
    pub(crate) result: &'static str,
}

pub(crate) fn answer(root: &Path, data: &Path, question: &Question<'_>, time: Duration, stopped: &dyn Fn() -> bool) -> Option<Answer> {
    let start = Instant::now();
    let stopped = &|| stopped() || start.elapsed() >= time;
    let tree = files::Tree::read(root, data, time, stopped)?;
    let paths = tree.paths();
    let answer = match question {
        Question::Name(words) => {
            let file = if let [one] = words { reply::file(&tree, &paths, one, None, stopped) } else { None };
            file.or_else(|| search::Index::read(&tree, &paths, words, stopped)?.reply(&tree, &paths, stopped))
        }
        Question::Path(path) => reply::file(&tree, &paths, path, None, stopped),
        Question::Body(path, name) => reply::file(&tree, &paths, path, Some(name), stopped),
    };
    if stopped() { None } else { answer }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Function,
    Type,
    Impl,
    Module,
    Constant,
    Static,
    Macro,
}

#[derive(Debug)]
pub struct Definition<'a> {
    pub kind: Kind,
    pub name: &'a str,
    pub container: Option<&'a str>,
    /// Whole definition, including its outer attributes.
    pub span: Range<usize>,
    pub signature: Range<usize>,
    /// Includes braces, when there is a braced body.
    pub body: Option<Range<usize>>,
    pub docs: Option<Range<usize>>,
    pub first: usize,
    pub last: usize,
    pub test: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UseKind {
    Name,
    Call,
    Import,
    Reexport,
}

#[derive(Debug)]
pub struct Use<'a> {
    pub name: &'a str,
    pub offset: usize,
    pub line: usize,
    pub kind: UseKind,
}

#[derive(Default, Debug)]
pub struct Source<'a> {
    pub definitions: Vec<Definition<'a>>,
    pub uses: Vec<Use<'a>>,
}
