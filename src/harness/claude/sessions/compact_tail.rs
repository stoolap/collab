//! The messages Claude Code 2.1.358 kept when it summarized part of a session.

use std::collections::HashMap;

use super::*;

const READ_LIMIT: u64 = 4 << 20;
const TEXT_LIMIT: usize = 16 << 10;

pub(in crate::harness::claude) fn preserved_messages(path: &Path, session: &str, boundary: &str, anchor: &str) -> io::Result<String> {
    let mut file = open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(READ_LIMIT)))?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT).read_to_end(&mut bytes)?;
    render(&bytes, session, boundary, anchor).ok_or_else(|| io::Error::other("could not identify the messages kept after compaction"))
}

fn render(bytes: &[u8], session: &str, boundary: &str, anchor: &str) -> Option<String> {
    if !is_id(boundary) || !is_id(anchor) {
        return None;
    }
    // The boundary is appended. Its preserved IDs usually point to rows
    // before it. The anchor is the summary user record, the next one with
    // an ID: Claude Code can write its own records without one between them.
    let same_session = |row: &Value| row["sessionId"] == session && row["isSidechain"] != true;
    let rows = || {
        bytes.split_inclusive(|&b| b == b'\n').filter_map(|line| {
            let row = serde_json::from_slice::<Value>(line.strip_suffix(b"\n")?).ok()?;
            same_session(&row).then_some(row)
        })
    };
    let mut after = rows().skip_while(|r| r["uuid"] != boundary);
    let row = after.next()?;
    if row["type"] != "system" || row["subtype"] != "compact_boundary" {
        return None;
    }
    let summary = after.find(|r| !r["uuid"].is_null())?;
    if summary["uuid"] != anchor || summary["parentUuid"] != boundary || summary["type"] != "user" || summary["isCompactSummary"] != true {
        return None;
    }
    let kept = &row["compactMetadata"]["preservedMessages"];
    if kept["anchorUuid"] != anchor {
        return None;
    }
    let ids = kept["uuids"].as_array()?;
    let mut positions = HashMap::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        let id = id.as_str().filter(|id| is_id(id) && *id != boundary && *id != anchor)?;
        if positions.insert(id, i).is_some() {
            return None;
        }
    }
    let mut turns = vec![None; ids.len()];
    for row in rows() {
        if let Some(&i) = row["uuid"].as_str().and_then(|id| positions.get(id)) {
            if turns[i].is_some() {
                return None;
            }
            turns[i] = Some(text_of(&row)?);
        }
    }
    let mut turns = turns.into_iter().collect::<Option<Vec<_>>>()?;
    turns.retain(|text| !text.is_empty());
    let mut total = 0;
    let first = turns.len()
        - turns
            .iter()
            .rev()
            .take_while(|s| {
                total += s.len() + 1;
                total <= TEXT_LIMIT
            })
            .count();
    let mut text = turns[first..].join("\n");
    if first > 0 {
        text = format!("{first} earlier messages are only in the transcript.\n{text}");
    }
    Some(text)
}

fn text_of(row: &Value) -> Option<String> {
    let kind = row["type"].as_str();
    let subtype = row["subtype"].as_str();
    if row["isMeta"] == true || row["isCompactSummary"] == true || (kind, subtype) == (Some("system"), Some("local_command")) {
        return Some(String::new());
    }
    let (role, author) = match kind {
        Some("user") => ("user", "User"),
        Some("assistant") => ("assistant", "Assistant"),
        _ => {
            crate::log!("claude: unknown retained record type {kind:?}, subtype {subtype:?}");
            return None;
        }
    };
    let message = &row["message"];
    if message["role"] != role {
        return None;
    }
    let content = &message["content"];
    if let Some(text) = content.as_str() {
        return Some(if text.is_empty() { String::new() } else { format!("{author}: {text}") });
    }
    let mut lines = Vec::new();
    for block in content.as_array()? {
        match block["type"].as_str()? {
            "text" => {
                let text = block["text"].as_str()?;
                if !text.is_empty() {
                    lines.push(format!("{author}: {text}"));
                }
            }
            "tool_use" | "server_tool_use" => lines.push(format!("{author}: tool: {}", block["name"].as_str()?)),
            _ => {}
        }
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests;
