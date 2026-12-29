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

//! The models and effort levels a member can use, and the names the person
//! types and sees for them.

use super::*;

/// Each program's suggested models in picker order, each followed by the
/// ones its service lists, then the group's default; beside each, the
/// name its service gives it ("GPT-6.2 Sol"), else "".
pub(super) fn model_rows(include_others: bool) -> impl Iterator<Item = (String, String)> {
    harness::Kind::ALL
        .into_iter()
        // the codex wrapper is no choice: its models run on OpenAI
        .filter(|&k| k != harness::Kind::Wrapper)
        .filter(move |&k| include_others || k != harness::Kind::Others)
        .flat_map(|k| {
            let f = k.features();
            let listed = f.listed.map(|l| l()).unwrap_or_default();
            f.models.iter().map(|m| ((*m).to_owned(), String::new())).chain(listed.into_iter().map(move |(m, name)| (format!("{}{m}", f.prefix), name)))
        })
        .chain([("default".to_owned(), String::new())])
}

/// `model_rows`' models alone.
pub(super) fn model_ids() -> impl Iterator<Item = String> {
    model_rows(true).map(|(m, _)| m)
}

pub(crate) fn sign_in_choice(id: &str) -> Option<Provider> {
    Provider::named(id.strip_prefix("login:")?)
}

/// Why no OpenAI model is listed, when none is: the plan's list comes
/// with a sign-in.
pub(super) fn unlisted() -> Option<&'static str> {
    Provider::group_account().models().is_empty().then_some("sign in to see the plan's models")
}

/// Whether /model and /spawn accept this choice.
pub(super) fn known_model(m: &str) -> bool {
    let m = crate::model_names::openai_of(m);
    m == "default" || harness::Kind::of(Some(&m)).features().accepts(&m)
}

/// A model as the screen names it, company/model:
/// Claude Code's aliases are kept bare, as it takes them.
pub(crate) fn shown(m: &str) -> String {
    if m == "default" || m.contains('/') { m.to_owned() } else { format!("{}{m}", harness::Kind::of(Some(m)).features().prefix) }
}

/// A typed model as it is kept: anthropic/opus is Claude Code's opus, and
/// the old OpenAI alias and the wrapper's codex/X are openai/X.
pub(super) fn typed(m: &str) -> String {
    let m = crate::model_names::openai_of(m);
    harness::Kind::of(Some(&m)).features().typed(&m).to_owned()
}

/// The models by their shown names, for a usage line.
pub(super) fn models_shown(default: bool) -> String {
    let choices = model_ids().filter(|m| default || m != "default").map(|m| shown(&m));
    let custom = harness::Kind::ALL
        .into_iter()
        .filter(|&k| k != harness::Kind::Wrapper)
        .map(|k| k.features())
        .filter(|f| !f.bare_aliases && f.listed.is_none() && !f.catalog_ids)
        .map(|f| format!("{}…", f.prefix));
    choices.chain(custom).chain(unlisted().map(str::to_owned)).collect::<Vec<_>>().join(", ")
}

/// The effort levels a member can think at (/effort), least first.
pub(super) const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "default"];

pub(crate) fn efforts_for(kind: harness::Kind) -> &'static [&'static str] {
    kind.features().efforts.unwrap_or(&EFFORTS)
}

pub(crate) fn members_effort_label<'a>(kind: harness::Kind, effort: &'a str, claude_default: &'a str) -> &'a str {
    if effort != "default" { effort } else { kind.features().default_effort.unwrap_or(claude_default) }
}
