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

//! A provider rejection that a screen can show as parts or as one line.

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    SignInAgain,
    TryAgain,
    UseAnotherApiKey,
}

impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::SignInAgain => "Sign in again",
            Self::TryAgain => "Try again",
            Self::UseAnotherApiKey => "Use another API key",
        }
    }
}

/// What a detail names for a code outside Collab's own list.
pub const UNKNOWN_CODE: &str = "unrecognized code";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Detail {
    pub stage: &'static str,
    pub status: Option<u16>,
    /// A name from Collab's own list, never text borrowed from a reply.
    pub code: Option<&'static str>,
}

impl fmt::Display for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.stage)?;
        if let Some(status) = self.status {
            write!(f, ", HTTP {status}")?;
        }
        if let Some(code) = self.code {
            write!(f, ", {code}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notice {
    pub title: &'static str,
    pub next: &'static str,
    pub detail: Detail,
    pub action: Option<Action>,
    plain: String,
}

impl Notice {
    pub fn new(title: &'static str, next: &'static str, detail: Detail, action: Option<Action>) -> Self {
        // Keep the existing screens on a borrowed string. Do not format on each frame.
        let plain = format!("{title}. {next} ({detail})");
        Self { title, next, detail, action, plain }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ErrorText {
    Plain(String),
    Notice(Box<Notice>),
}

impl ErrorText {
    pub(crate) fn notice(&self) -> Option<&Notice> {
        match self {
            Self::Plain(_) => None,
            Self::Notice(notice) => Some(notice),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            Self::Notice(notice) => &notice.plain,
        }
    }
}

impl fmt::Display for ErrorText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ErrorText> for String {
    fn from(error: ErrorText) -> Self {
        match error {
            ErrorText::Plain(text) => text,
            ErrorText::Notice(notice) => notice.plain,
        }
    }
}

impl From<String> for ErrorText {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

impl From<Notice> for ErrorText {
    fn from(notice: Notice) -> Self {
        Self::Notice(Box::new(notice))
    }
}

impl From<&str> for ErrorText {
    fn from(text: &str) -> Self {
        Self::Plain(text.to_owned())
    }
}
