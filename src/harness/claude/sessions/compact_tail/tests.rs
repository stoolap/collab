use serde_json::json;

use super::*;

const SESSION: &str = "00000000-0000-4000-8000-000000000000";
const BOUNDARY: &str = "00000000-0000-4000-8000-000000000001";
const ANCHOR: &str = "00000000-0000-4000-8000-000000000002";
const USER: &str = "00000000-0000-4000-8000-000000000003";
const ASSISTANT: &str = "00000000-0000-4000-8000-000000000004";
const TOOL_RESULT: &str = "00000000-0000-4000-8000-000000000005";
const LOCAL_COMMAND: &str = "00000000-0000-4000-8000-000000000006";

fn transcript(user: &str, ids: &[&str], anchor: &str) -> String {
    [
        json!({"uuid": USER, "sessionId": SESSION, "type": "user", "message": {"role": "user", "content": user}}),
        json!({"uuid": ASSISTANT, "sessionId": SESSION, "type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "thinking", "thinking": "Do not carry this thought."},
            {"type": "text", "text": "I will look."},
            {"type": "tool_use", "name": "Read", "input": {"path": "not part of the record"}},
            {"type": "text", "text": "One report."},
        ]}}),
        json!({"uuid": TOOL_RESULT, "sessionId": SESSION, "type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "Do not carry the tool result."},
        ]}}),
        json!({"uuid": LOCAL_COMMAND, "sessionId": SESSION, "type": "system", "subtype": "local_command", "content": "Do not carry the command."}),
        json!({"uuid": BOUNDARY, "sessionId": SESSION, "type": "system", "subtype": "compact_boundary", "compactMetadata": {
            "preservedMessages": {"anchorUuid": anchor, "uuids": ids},
        }}),
        json!({"uuid": ANCHOR, "parentUuid": BOUNDARY, "sessionId": SESSION, "type": "user", "isCompactSummary": true}),
    ]
    .into_iter()
    .fold(String::new(), |text, row| format!("{text}{row}\n"))
}

#[test]
fn claude_compaction_tail_preserves_text_and_tool_names_in_message_order() {
    let rows = transcript("Open the report.", &[USER, ASSISTANT, TOOL_RESULT], ANCHOR);
    assert_eq!(
        render(rows.as_bytes(), SESSION, BOUNDARY, ANCHOR).unwrap(),
        "User: Open the report.\nAssistant: I will look.\nAssistant: tool: Read\nAssistant: One report."
    );
    let large = transcript(&"ö".repeat(TEXT_LIMIT / 2), &[USER, ASSISTANT], ANCHOR);
    assert_eq!(
        render(large.as_bytes(), SESSION, BOUNDARY, ANCHOR).unwrap(),
        "1 earlier messages are only in the transcript.\nAssistant: I will look.\nAssistant: tool: Read\nAssistant: One report."
    );
}

#[test]
fn claude_compaction_tail_skips_only_the_known_local_command() {
    let user = "ö".repeat(TEXT_LIMIT / 2);
    let baseline = transcript(&user, &[USER, ASSISTANT], ANCHOR);
    let rows = transcript(&user, &[LOCAL_COMMAND, USER, ASSISTANT], ANCHOR);
    let expected = render(baseline.as_bytes(), SESSION, BOUNDARY, ANCHOR).unwrap();
    assert_eq!(render(rows.as_bytes(), SESSION, BOUNDARY, ANCHOR), Some(expected));
    let unknown = rows.replace("\"local_command\"", "\"unknown_command\"");
    assert!(render(unknown.as_bytes(), SESSION, BOUNDARY, ANCHOR).is_none());
}

#[test]
fn claude_compaction_tail_skips_only_records_without_an_id_before_the_summary() {
    let rows = transcript("Open the report.", &[USER], ANCHOR);
    let (before, summary) = rows.trim_end().rsplit_once('\n').unwrap();
    let with = |record: Value| format!("{before}\n{record}\n{summary}\n");
    let flow = json!({"type": "data-flow-records", "v": 1, "sessionId": SESSION, "records": [], "snapshot": {}});
    assert_eq!(render(with(flow).as_bytes(), SESSION, BOUNDARY, ANCHOR).as_deref(), Some("User: Open the report."));
    let message =
        json!({"uuid": "00000000-0000-4000-8000-000000000007", "sessionId": SESSION, "type": "user", "message": {"role": "user", "content": "Later."}});
    assert!(render(with(message).as_bytes(), SESSION, BOUNDARY, ANCHOR).is_none());
}

#[test]
fn claude_compaction_tail_rejects_an_unknown_boundary_anchor_or_message() {
    for (ids, anchor, boundary) in [(&[USER][..], USER, BOUNDARY), (&[BOUNDARY][..], ANCHOR, BOUNDARY), (&[USER][..], ANCHOR, ASSISTANT)] {
        let rows = transcript("Open the report.", ids, anchor);
        assert!(render(rows.as_bytes(), SESSION, boundary, ANCHOR).is_none());
    }
    let rows = transcript("Open the report.", &[USER], ANCHOR).lines().skip(1).collect::<Vec<_>>().join("\n") + "\n";
    assert!(render(rows.as_bytes(), SESSION, BOUNDARY, ANCHOR).is_none());
}
