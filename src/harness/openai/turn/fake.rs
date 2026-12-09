//! Responses stream bodies for tests, on every platform.

use serde_json::Value;

pub(in super::super) fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

pub(in super::super) fn done(input: u64) -> Value {
    serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": input, "output_tokens": 5}}})
}

pub(in super::super) fn answer(text: &str) -> String {
    sse(&[
        serde_json::json!({"type": "response.output_text.delta", "delta": text}),
        serde_json::json!({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}),
        done(100),
    ])
}
