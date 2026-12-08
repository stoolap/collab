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

//! A codex thread's conversation, read from its rollout file, as the items
//! an OpenAI member goes on with (task 889). Only what the OpenAI member
//! can use is kept: user and assistant messages. codex's own
//! instructions, reasoning and tool calls are left out: the tools they
//! name (exec, sleep …) are not the member's. So are its encrypted
//! items: they were made for codex's client (task 962).

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// How many forks deep a thread's parents are read.
const FORKS_MAX: usize = 16;

/// codex's home, whose sessions/ holds the rollouts: $CODEX_HOME, else
/// ~/.codex.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".codex")))
}

/// What codex puts first in a user message of its own, not the user's.
const CONTEXT: &str = "<environment_context>";

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(default)]
    ordinal: Option<u64>,
    #[serde(rename = "type")]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Meta {
    #[serde(default)]
    forked_from_id: Option<String>,
    #[serde(default)]
    forked_from_ordinal_exclusive: Option<u64>,
}

#[derive(Deserialize)]
struct Item<'a> {
    #[serde(rename = "type")]
    kind: Cow<'a, str>,
    #[serde(default)]
    role: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    content: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Part<'a> {
    #[serde(default, borrow)]
    text: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Compacted<'a> {
    #[serde(borrow)]
    replacement_history: Option<Vec<&'a RawValue>>,
    #[serde(default, borrow)]
    message: Option<Cow<'a, str>>,
}

/// An item as the member sends it: no ids, no codex metadata.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Out<'a> {
    Message { role: &'a str, content: &'a RawValue },
}

/// The items of codex thread `thread`, from its rollout under
/// `home`/sessions, in order. Err says why the rollout cannot be read.
pub fn import(home: &Path, thread: &str) -> Result<Vec<Box<RawValue>>, String> {
    let mut items = Vec::new();
    read(home, thread, None, 0, &mut items)?;
    Ok(items)
}

/// Adds the items of `thread`'s rollout to `items`, the lines before
/// ordinal `upto` only when given; its parent's first when it is a fork.
fn read(home: &Path, thread: &str, upto: Option<u64>, depth: usize, items: &mut Vec<Box<RawValue>>) -> Result<(), String> {
    let path = find(&home.join("sessions"), thread).ok_or_else(|| format!("no rollout of thread {thread}"))?;
    let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = String::new();
    let mut reader = BufReader::new(file);
    let mut n = 0usize;
    loop {
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => n += 1,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        if buf.trim().is_empty() {
            continue;
        }
        let bad = |e: serde_json::Error| format!("{}:{n}: {e}", path.display());
        let line: Line = serde_json::from_str(&buf).map_err(bad)?;
        if upto.is_some_and(|u| line.ordinal.is_some_and(|o| o >= u)) {
            break;
        }
        match &*line.kind {
            "session_meta" => {
                let meta: Meta = serde_json::from_str(line.payload.get()).map_err(bad)?;
                if let Some(parent) = meta.forked_from_id {
                    if depth == FORKS_MAX {
                        return Err(format!("thread {thread}: more than {FORKS_MAX} forks deep"));
                    }
                    read(home, &parent, meta.forked_from_ordinal_exclusive, depth + 1, items)?;
                }
            }
            "response_item" => keep(line.payload, items).map_err(bad)?,
            "compacted" => {
                let c: Compacted = serde_json::from_str(line.payload.get()).map_err(bad)?;
                if let Some(history) = c.replacement_history {
                    items.clear();
                    for item in history {
                        keep(item, items).map_err(bad)?;
                    }
                } else if let Some(summary) = c.message.filter(|m| !m.is_empty()) {
                    // an older codex kept only the summary's text: its
                    // user messages stay, the summary after them, as
                    // codex rebuilds it (rollout_reconstruction.rs); an
                    // earlier summary goes, as codex's compact.rs drops it
                    let head = format!("{}\n", super::turn::SUMMARY);
                    items.retain(|i| user_text(i).is_some_and(|t| !t.starts_with(&head)));
                    let text = format!("{head}{summary}");
                    let content = serde_json::json!([{ "type": "input_text", "text": text }]);
                    let content = serde_json::value::to_raw_value(&content).map_err(bad)?;
                    items.push(serde_json::value::to_raw_value(&Out::Message { role: "user", content: &content }).map_err(bad)?);
                } else {
                    return Err(format!("{}:{n}: a compaction with no replacement_history", path.display()));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Adds `raw` to `items` when the member can use it.
fn keep(raw: &RawValue, items: &mut Vec<Box<RawValue>>) -> Result<(), serde_json::Error> {
    let item: Item = serde_json::from_str(raw.get())?;
    let out = match (&*item.kind, item.role.as_deref(), item.content) {
        ("message", Some(role @ ("user" | "assistant")), Some(content)) => {
            if role == "user" && codex_s(content)? {
                return Ok(());
            }
            Out::Message { role, content }
        }
        // a compaction is encrypted for codex's client, which the
        // official route may refuse: its replacement's messages stay
        _ => return Ok(()),
    };
    items.push(serde_json::value::to_raw_value(&out)?);
    Ok(())
}

/// The first text of `item` when it is a user message.
fn user_text(item: &RawValue) -> Option<String> {
    let item: Item = serde_json::from_str(item.get()).ok()?;
    if (&*item.kind, item.role.as_deref()) != ("message", Some("user")) {
        return None;
    }
    let parts: Vec<Part> = serde_json::from_str(item.content?.get()).ok()?;
    Some(parts.into_iter().next().and_then(|p| p.text).unwrap_or_default().into_owned())
}

/// Whether a user message's `content` is codex's context, not the user's.
fn codex_s(content: &RawValue) -> Result<bool, serde_json::Error> {
    let parts: Vec<Part> = serde_json::from_str(content.get())?;
    Ok(parts.first().and_then(|p| p.text.as_deref()).is_some_and(|t| t.starts_with(CONTEXT)))
}

/// The rollout file of `thread` under `dir`: its name ends in -<thread>.jsonl.
fn find(dir: &Path, thread: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if let Some(p) = find(&path, thread) {
                return Some(p);
            }
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.strip_suffix(".jsonl").and_then(|s| s.strip_suffix(thread)).is_some_and(|s| s.ends_with('-'))
        {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(home: &Path, day: &str, thread: &str, lines: &[&str]) {
        let dir = home.join("sessions").join(day);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("rollout-2026-12-07T10-00-00-{thread}.jsonl")), lines.join("\n")).unwrap();
    }

    fn texts(items: &[Box<RawValue>]) -> Vec<String> {
        items.iter().map(|i| i.get().to_owned()).collect()
    }

    const META: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t1","forked_from_id":null}}"#;

    fn msg(ordinal: u32, role: &str, text: &str) -> String {
        format!(
            r#"{{"ordinal":{ordinal},"type":"response_item","payload":{{"type":"message","id":"msg_{ordinal}","role":"{role}","phase":"final_answer","content":[{{"type":"input_text","text":"{text}"}}],"internal_chat_message_metadata_passthrough":{{"turn_id":"x"}}}}}}"#
        )
    }

    #[test]
    fn a_thread_s_messages_come_without_codex_s_own_items() {
        let home = tempfile::tempdir().unwrap();
        let lines = [
            META.to_owned(),
            msg(1, "developer", "You are Codex"),
            // the official route refuses a system message
            msg(1, "system", "You are Codex"),
            msg(2, "user", "<environment_context> <cwd>/r</cwd>"),
            msg(3, "user", "hi"),
            r#"{"ordinal":4,"type":"response_item","payload":{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"e"}}"#.to_owned(),
            r#"{"ordinal":5,"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"exec","input":"1"}}"#.to_owned(),
            r#"{"ordinal":6,"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"1"}}"#.to_owned(),
            r#"{"ordinal":7,"type":"response_item","payload":{"type":"configuration_update","reasoning":{"effort":"low"}}}"#.to_owned(),
            r#"{"ordinal":8,"type":"event_msg","payload":{"type":"token_count"}}"#.to_owned(),
            msg(9, "assistant", "hello"),
            String::new(),
        ];
        write(home.path(), "2026/12/07", "t1", &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let items = import(home.path(), "t1").unwrap();
        assert_eq!(
            texts(&items),
            [
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}"#,
                r#"{"type":"message","role":"assistant","content":[{"type":"input_text","text":"hello"}]}"#,
            ]
        );
    }

    #[test]
    fn a_compaction_replaces_what_came_before() {
        let home = tempfile::tempdir().unwrap();
        let compacted = r#"{"ordinal":3,"type":"compacted","payload":{"message":"","replacement_history":[{"type":"additional_tools","tools":[]},{"type":"message","role":"user","content":[{"type":"input_text","text":"kept"}]},{"type":"compaction","id":"cmp_1","encrypted_content":"ENC"}]}}"#;
        let lines = [META.to_owned(), msg(1, "user", "old"), msg(2, "assistant", "old answer"), compacted.to_owned(), msg(4, "user", "new")];
        write(home.path(), "2026/12/07", "t1", &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let items = import(home.path(), "t1").unwrap();
        assert_eq!(
            texts(&items),
            [
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"kept"}]}"#,
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"new"}]}"#,
            ]
        );
    }

    #[test]
    fn an_older_compaction_keeps_the_user_s_messages_and_its_summary() {
        let home = tempfile::tempdir().unwrap();
        let legacy = r#"{"ordinal":3,"type":"compacted","payload":{"message":"the work so far"}}"#;
        let lines = [META.to_owned(), msg(1, "user", "ask"), msg(2, "assistant", "answer"), legacy.to_owned(), msg(4, "user", "new")];
        write(home.path(), "2026/12/07", "t1", &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let summary = format!("{}\\nthe work so far", super::super::turn::SUMMARY);
        assert_eq!(
            texts(&import(home.path(), "t1").unwrap()),
            [
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"ask"}]}"#.to_owned(),
                format!(r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{summary}"}}]}}"#),
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"new"}]}"#.to_owned(),
            ]
        );
        // a second one: the user's messages and its summary, not the first's
        let again = r#"{"ordinal":5,"type":"compacted","payload":{"message":"the rest"}}"#;
        let lines = [lines.to_vec(), vec![again.to_owned()]].concat();
        write(home.path(), "2026/12/07", "t1", &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let rest = format!("{}\\nthe rest", super::super::turn::SUMMARY);
        assert_eq!(
            texts(&import(home.path(), "t1").unwrap()),
            [
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"ask"}]}"#.to_owned(),
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"new"}]}"#.to_owned(),
                format!(r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{rest}"}}]}}"#),
            ]
        );
    }

    #[test]
    fn a_fork_takes_its_parent_s_lines_before_the_fork_first() {
        let home = tempfile::tempdir().unwrap();
        let parent = [META.to_owned(), msg(1, "user", "a"), msg(2, "assistant", "b"), msg(3, "user", "after the fork")];
        write(home.path(), "2026/12/06", "t1", &parent.iter().map(String::as_str).collect::<Vec<_>>());
        let child = [
            r#"{"ordinal":3,"type":"session_meta","payload":{"id":"t2","forked_from_id":"t1","forked_from_ordinal_exclusive":3}}"#.to_owned(),
            msg(3, "user", "c"),
        ];
        write(home.path(), "2026/12/07", "t2", &child.iter().map(String::as_str).collect::<Vec<_>>());
        let got: Vec<String> = texts(&import(home.path(), "t2").unwrap());
        let said: Vec<&str> = got.iter().map(|t| t.split("\"text\":\"").nth(1).unwrap().split('"').next().unwrap()).collect();
        assert_eq!(said, ["a", "b", "c"]);
    }

    #[test]
    fn a_rollout_that_cannot_be_read_says_why() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(import(home.path(), "t9").unwrap_err(), "no rollout of thread t9");
        write(home.path(), "2026/12/07", "t1", &[META, "{not json"]);
        assert!(import(home.path(), "t1").unwrap_err().contains(":2: "));
        let cut = r#"{"ordinal":1,"type":"compacted","payload":{"message":""}}"#;
        write(home.path(), "2026/12/07", "t2", &[META, cut]);
        assert!(import(home.path(), "t2").unwrap_err().ends_with("a compaction with no replacement_history"));
        // a thread that is its own parent ends, and says so
        let own = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t3","forked_from_id":"t3","forked_from_ordinal_exclusive":5}}"#;
        write(home.path(), "2026/12/07", "t3", &[own]);
        assert!(import(home.path(), "t3").unwrap_err().contains("forks deep"));
    }
}
