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

//! An opened record's text: a call's input, and a result that is JSON, as
//! fields, a name and its value; any other text as it came.

use super::render::wrap;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use serde_json::{Map, Value};
use unicode_width::UnicodeWidthStr;

const RESULT: &str = "── result ──";
/// A longer name has its value under it, so it takes no room from the others.
const NAME: usize = 24;
const GAP: usize = 2;

/// `detail` in lines at most `w` wide where it is fields; the box wraps
/// the rest.
pub(super) fn lines(detail: &str, w: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let (input, result) = detail.split_once(&format!("\n\n{RESULT}\n")).map_or((detail, None), |(input, result)| (input, Some(result)));
    part(input, w, &mut out);
    if let Some(result) = result {
        out.extend([Line::default(), Line::styled(RESULT, Style::default().fg(Color::DarkGray))]);
        part(result, w, &mut out);
    }
    out
}

fn part(text: &str, w: usize, out: &mut Vec<Line<'static>>) {
    let Ok(object) = serde_json::from_str::<Map<String, Value>>(text) else {
        return out.extend(text.lines().map(|l| Line::raw(l.to_owned())));
    };
    let mut fields = Vec::with_capacity(object.len());
    for (name, value) in &object {
        flatten(name.clone(), value, &mut fields);
    }
    let dim = Style::default().fg(Color::DarkGray);
    let column = fields.iter().map(|(name, _)| name.width()).filter(|&n| n <= NAME).max().unwrap_or(0) + GAP;
    for (name, value) in fields {
        let mut rows = wrap(&value, w.saturating_sub(column)).into_iter();
        if name.width() + GAP > column {
            out.push(Line::styled(name, dim));
        } else {
            out.push(Line::from(vec![Span::styled(format!("{name:<column$}"), dim), Span::raw(rows.next().unwrap_or_default())]));
        }
        out.extend(rows.map(|row| Line::raw(format!("{:column$}{row}", ""))));
    }
}

/// A value inside another has the names of both: "edits.1.old_string".
fn flatten(name: String, value: &Value, out: &mut Vec<(String, String)>) {
    let nested = |v: &Value| v.is_object() || v.is_array();
    match value {
        Value::Object(map) if !map.is_empty() => map.iter().for_each(|(key, v)| flatten(format!("{name}.{key}"), v, out)),
        Value::Array(list) if list.iter().any(nested) => list.iter().enumerate().for_each(|(n, v)| flatten(format!("{name}.{}", n + 1), v, out)),
        Value::Array(list) if !list.is_empty() => out.push((name, list.iter().map(plain).collect::<Vec<_>>().join(", "))),
        _ => out.push((name, plain(value))),
    }
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        Value::Null | Value::Array(_) | Value::Object(_) => "none".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(detail: &str, w: usize) -> Vec<String> {
        lines(detail, w).iter().map(|l| l.to_string().trim_end().to_owned()).collect()
    }

    #[test]
    fn a_call_is_a_name_and_a_value_a_line() {
        let input = serde_json::json!({"command": "git status --short", "description": "Show the changed files", "timeout": 120000});
        let detail = format!("{}\n\n── result ──\n M src/main.rs\n{{not json", serde_json::to_string_pretty(&input).unwrap());
        assert_eq!(
            text(&detail, 80),
            [
                "command      git status --short",
                "description  Show the changed files",
                "timeout      120000",
                "",
                "── result ──",
                " M src/main.rs",
                "{not json"
            ]
        );
    }

    #[test]
    fn a_long_value_is_whole_under_its_own_column() {
        let command = format!("printf %s\n  {}", "word ".repeat(30).trim_end());
        let shown = text(&serde_json::json!({ "command": command }).to_string(), 40);
        assert_eq!(shown[0], "command  printf %s");
        assert!(shown[1].starts_with("           word word"), "{shown:#?}");
        assert!(shown[1..].iter().all(|l| l.starts_with("         ") && l.width() <= 40), "{shown:#?}");
        assert_eq!(shown.concat().matches("word").count(), 30);
    }

    #[test]
    fn no_field_shows_json() {
        let input = serde_json::json!({
            "edits": [{"old": "a", "new": "b"}],
            "paths": ["src", "tests"],
            "options": {},
            "why": null,
            "a_name_that_is_longer_than_the_column": "x"
        });
        let mut shown = text(&input.to_string(), 80);
        shown.sort();
        assert_eq!(
            shown,
            [
                "             x",
                "a_name_that_is_longer_than_the_column",
                "edits.1.new  b",
                "edits.1.old  a",
                "options      none",
                "paths        src, tests",
                "why          none",
            ]
        );
    }
}
