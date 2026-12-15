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

//! Prefixes kept in model picks and session ids, including old formats.

pub(crate) const OPENAI_MODEL: &str = "openai/";
pub(crate) const WRAPPER_MODEL: &str = "codex/";

pub(crate) const OLD_MODEL: &str = "native/";
const OLD_SESSION: &str = "native-";

/// Used as the session id and prompt cache key, and kept by the store.
pub(crate) const OPENAI_SESSION: &str = "openai-";

/// A model as collab runs it for OpenAI: the wrapper's "codex/X" and
/// the old OpenAI alias are "openai/X"; any other is itself.
pub fn openai_of(model: &str) -> std::borrow::Cow<'_, str> {
    match model.strip_prefix(WRAPPER_MODEL).or_else(|| model.strip_prefix(OLD_MODEL)) {
        Some(name) => format!("{OPENAI_MODEL}{name}").into(),
        None => model.into(),
    }
}

/// A model as the old picks file kept it: its old alias is
/// "openai/X", and its "openai/X" the wrapper's, "codex/X".
pub fn of_old_picks(model: &str) -> String {
    match model.strip_prefix(OPENAI_MODEL) {
        Some(name) => format!("{WRAPPER_MODEL}{name}"),
        None => openai_of(model).into_owned(),
    }
}

pub(crate) fn is_openai_session(session: &str) -> bool {
    session.starts_with(OPENAI_SESSION) || session.starts_with(OLD_SESSION)
}
