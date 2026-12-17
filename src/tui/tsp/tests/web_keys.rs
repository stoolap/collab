//! The web library writes keys and pastes as Tern writes them to the pty
//! (web/fixtures/keys.jsonl, checked against its encoder by the web tests):
//! collab's SDK reads each as the key named, and a paste as one paste that
//! forges no event.

use tern_sdk::input::{Item, Parser};
use tern_sdk::keys::Decoder;

#[derive(serde::Deserialize)]
struct Case {
    data: String,
    sdk: Option<String>,
    text: Option<String>,
}

fn read(data: &str) -> Vec<tern_sdk::keys::Key> {
    let mut bytes = Vec::new();
    let mut parser = Parser::new();
    let mut items = parser.feed(data.as_bytes());
    items.extend(parser.flush());
    for item in items {
        match item {
            Item::Keys(keys) => bytes.extend(keys),
            other => panic!("{data:?} reads as {other:?}, not keys"),
        }
    }
    let mut decoder = Decoder::new();
    let mut keys = decoder.feed(&bytes);
    keys.extend(decoder.flush());
    keys
}

#[test]
fn web_keys_read_as_the_keys_tern_writes() {
    for line in include_str!("../../../../web/fixtures/keys.jsonl").lines() {
        let case: Case = serde_json::from_str(line).unwrap();
        let keys = read(&case.data);
        assert_eq!(keys.len(), 1, "{line}: {keys:?}");
        match &case.sdk {
            Some(chord) => assert!(keys[0].is(chord), "{line}: {:?}", keys[0]),
            None => assert_eq!(keys[0].name, "paste", "{line}"),
        }
        if let Some(text) = &case.text {
            assert_eq!(keys[0].text.as_ref(), Some(text), "{line}");
        }
    }
}
