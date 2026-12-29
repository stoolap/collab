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

//! What fills a member's context: the table read from /context or made from
//! the last request, and the copy kept over a restart.

use super::*;

/// What fills a member's context, as Claude Code's /context tells it: its
/// model, the tokens used of its window, and each category's tokens and
/// share of the window in percent.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub model: String,
    pub used: u64,
    pub window: u64,
    pub rows: Vec<(String, u64, f64)>,
    pub(super) request_cache: Option<(u64, u64)>,
}

impl Usage {
    /// The count and model share a line. An OpenAI request's cache counts do not.
    pub(crate) fn heading(&self) -> (String, &str, Option<String>) {
        let size = format!("{} of {}", k(self.used), k(self.window));
        let cache = self.request_cache.map(|(cached, new)| format!("last request · cached {} · new {}", count(cached), count(new)));
        (size, &self.model, cache)
    }
}

/// An OpenAI member's context as its last answered request filled it, in
/// the /context table's form: none before its first, after a compaction
/// (its request held the context before it) or with no window known. Its
/// rows are as Claude Code's /context's: its kept prompt's parts, estimated
/// from their size ("~"), then its conversation, the service's input less
/// them, its answer, and the room left, the buffer as `route`
/// compacts.
pub(crate) fn requested(a: &Agent, route: harness::provider::Route) -> Option<Usage> {
    let [input, cached, output, reasoning] = a.last;
    if !a.harness.features().records_requests || a.window == 0 || a.context == 0 || input == 0 || a.last_compact {
        return None;
    }
    let provider = Provider::for_kind(a.harness)?;
    let share = |n: u64| (n as f64 * 1000.0 / a.window as f64).round() / 10.0;
    let mut kept = a.prompt_tokens.as_ref().filter(|p| a.session.as_deref() == Some(p.0.as_str())).map_or([0; 4], |p| p.1);
    // a short conversation's input under the estimate: the parts shrink
    // with it, and the total stays the service's
    let sum: u64 = kept.iter().sum();
    if sum > input {
        kept = kept.map(|n| n * input / sum);
    }
    // past the compaction point the buffer holds part of the request: that
    // part is counted once, in its rows
    let buffer = (a.window - provider.compact_at(Some(a.window), route)).min(a.window.saturating_sub(input + output));
    let parts = ["System prompt ~", "AGENTS.md ~", "Skills ~", "Tools ~"].into_iter().zip(kept).filter(|p| p.1 > 0);
    let rows = parts.chain([
        ("Messages", input - kept.iter().sum::<u64>()),
        ("Reasoning", reasoning),
        ("Answer", output.saturating_sub(reasoning)),
        ("Free space", a.window.saturating_sub(input + output + buffer)),
        ("Autocompact buffer", buffer),
    ]);
    let model = a.model.as_deref().or_else(|| a.init.as_ref().map(|i| i.model.as_str())).unwrap_or_default();
    Some(Usage {
        model: model.strip_prefix(a.harness.features().prefix).unwrap_or(model).to_owned(),
        used: input + output,
        window: a.window,
        rows: rows.map(|(c, n)| (c.to_owned(), n, share(n))).collect(),
        request_cache: Some((cached, input.saturating_sub(cached))),
    })
}

/// Why an OpenAI member's Context shows no tokens: it compacted, or it sent
/// no request in this conversation.
pub(super) fn unmeasured(a: &Agent) -> String {
    if a.last_compact {
        format!("@{}'s context was compacted: its size comes with its next request", a.name)
    } else {
        format!("@{} has sent no request in this conversation", a.name)
    }
}

/// A member's last /context table brought to its context now (`tokens`,
/// as each call tells it): what else fills it hardly moves in a session,
/// so the difference is its messages', and less free space.
pub(crate) fn live(u: &Usage, tokens: u64) -> Usage {
    let mut u = u.clone();
    if tokens == 0 || u.window == 0 {
        return u;
    }
    let more = tokens as i64 - u.used as i64;
    for (c, n, share) in &mut u.rows {
        *n = match c.as_str() {
            "Messages" => (*n as i64 + more).max(0) as u64,
            "Free space" => (*n as i64 - more).max(0) as u64,
            _ => continue,
        };
        *share = (*n as f64 * 1000.0 / u.window as f64).round() / 10.0;
    }
    u.used = tokens;
    u
}

/// Reads /context's reply ("## Context Usage", a "**Tokens:** 14.6k / 1m
/// (1%)" line, then a "| Category | Tokens | Percentage |" table); None
/// for any other text. Public for the real smoke test, which reads a real
/// reply with it.
pub fn usage(text: &str) -> Option<Usage> {
    let rest = text.strip_prefix(member_types::CONTEXT_HEADING)?;
    // "14.6k", "1m", "~140", "823"
    let tokens = |s: &str| -> Option<u64> {
        let s = s.trim().trim_start_matches('~');
        let (n, times) = match s.chars().last()? {
            'k' => (&s[..s.len() - 1], 1e3),
            'm' => (&s[..s.len() - 1], 1e6),
            _ => (s, 1.0),
        };
        Some((n.parse::<f64>().ok()? * times).round() as u64)
    };
    let mut u = Usage { model: String::new(), used: 0, window: 0, rows: Vec::new(), request_cache: None };
    let mut table = false;
    for line in rest.lines().map(str::trim) {
        if let Some(m) = line.strip_prefix("**Model:**") {
            u.model = m.trim().to_owned();
        } else if let Some((used, window)) = line.strip_prefix("**Tokens:**").and_then(|t| t.split_once('/')) {
            u.used = tokens(used)?;
            u.window = tokens(window.split('(').next()?)?;
        } else if line.starts_with("| Category") {
            table = true;
        } else if table && line.starts_with('|') {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            if let [name, n, share] = cells[..]
                && let (Some(n), Ok(share)) = (tokens(n), share.trim_end_matches('%').parse())
            {
                u.rows.push((name.to_owned(), n, share));
            }
        } else if table {
            // the table ends; the ones after it are a category's parts
            break;
        }
    }
    (u.window > 0 && !u.rows.is_empty()).then_some(u)
}

/// Whether a /context table is of the model member `a` runs ("claude-opus-5-5"
/// both, a "[1m]" tail aside); a member not started yet, or whose program
/// says no model, is not known to run another.
pub(super) fn of_its_model(a: &Agent, u: &Usage) -> bool {
    let base = |m: &str| m.split('[').next().unwrap_or_default().trim().to_owned();
    a.init.as_ref().is_none_or(|i| i.model.is_empty() || base(&i.model) == base(&u.model))
}

/// Where a member's last /context reply is kept, so a restart, which goes
/// on with its session, has its table at once.
pub(super) fn context_file(paths: &Paths, name: &str) -> std::path::PathBuf {
    paths.data.join("context").join(format!("{name}.md"))
}

/// A renamed member's kept table goes with it: its conversation is the same.
pub(super) fn rename_context(paths: &Paths, old: &str, new: &str) {
    let _ = std::fs::rename(context_file(paths, old), context_file(paths, new));
}

/// The members' tables kept before a restart.
pub(super) fn kept_usages(paths: &Paths, names: &[String]) -> HashMap<String, Usage> {
    names.iter().filter_map(|n| Some((n.clone(), usage(&std::fs::read_to_string(context_file(paths, n)).ok()?)?))).collect()
}
