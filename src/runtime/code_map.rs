//! Source spans for read-only code navigation.

use std::ops::Range;

pub mod rust;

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
