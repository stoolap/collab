//! The lines of `collab web remote`. All of it comes from another machine:
//! each field is checked here, and a text of the host is only shown as text.

use std::io::{self, BufRead, Read};

use collab::text::plain;
use serde::Deserialize;
use serde_json::Value;

use super::Failure;

pub(super) const PROTOCOL: u32 = 1;
/// The host's own limit for the list, with some room.
const LINE_MAX: u64 = 72 << 10;
pub(super) const BEFORE_HELLO: usize = 64 << 10;
const GROUPS_MAX: usize = 64;
const TEXT_CHARS: usize = 1000;

/// None at the end; an inner None for a line over the cap.
pub(super) fn read_line(input: &mut impl BufRead) -> io::Result<Option<Option<Vec<u8>>>> {
    let mut line = Vec::new();
    input.take(LINE_MAX + 1).read_until(b'\n', &mut line)?;
    Ok(if line.len() as u64 > LINE_MAX { Some(None) } else { line.ends_with(b"\n").then_some(Some(line)) })
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Ready(String),
    Waiting(String),
    NoSuchFolder,
    NotAFolder,
    CannotReadFolder,
    OldHost,
    Failed(String),
}

impl Start {
    pub(super) fn read(line: &[u8]) -> Self {
        const UNKNOWN: &str = "Collab does not know this request.";
        let answer: Value = serde_json::from_slice(line).unwrap_or(Value::Null);
        let text = answer["text"].as_str().unwrap_or_default();
        match answer["error"].as_str() {
            Some("no_such_folder") => Self::NoSuchFolder,
            Some("not_a_folder") => Self::NotAFolder,
            Some("cannot_read_folder") => Self::CannotReadFolder,
            Some("request") if text == UNKNOWN => Self::OldHost,
            None if answer["error"].is_null() => {
                if let Some(id) = answer["id"].as_str().filter(|id| is_id(id)) {
                    match answer.get("starting") {
                        None => return Self::Ready(id.to_owned()),
                        Some(Value::Bool(true)) => return Self::Waiting(id.to_owned()),
                        _ => {}
                    }
                }
                Self::Failed(plain(text, TEXT_CHARS))
            }
            _ => Self::Failed(plain(text, TEXT_CHARS)),
        }
    }
}

/// Whether `text` has the form of a group's id.
pub fn is_id(text: &str) -> bool {
    is_hex(text, 16)
}

/// None for a line that is not collab's first one.
pub(super) fn hello(line: &[u8]) -> Option<Result<(), Failure>> {
    #[derive(Deserialize)]
    struct Hello {
        v: u32,
        collab: String,
    }
    let hello: Hello = serde_json::from_slice(line).ok()?;
    let version = !hello.collab.is_empty() && hello.collab.len() <= 32 && hello.collab.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b));
    version.then_some(if hello.v == PROTOCOL { Ok(()) } else { Err(Failure::OtherVersion(hello.collab)) })
}

/// The answer, or what the host says is wrong.
pub(super) fn answer(line: &[u8]) -> Result<Value, Failure> {
    let answer: Value = serde_json::from_slice(line).map_err(|_| Failure::Answer)?;
    match (&answer["error"], &answer["text"]) {
        (Value::Null, _) => Ok(answer),
        (Value::String(kind), Value::String(text)) if kind == "port_in_use" => Err(Failure::PortInUse(plain(text, TEXT_CHARS))),
        (Value::String(_), Value::String(text)) => Err(Failure::Refused(plain(text, TEXT_CHARS))),
        _ => Err(Failure::Answer),
    }
}

pub(super) fn proof(answer: &Value) -> Option<String> {
    answer["proof"].as_str().filter(|proof| is_hex(proof, 32)).map(str::to_owned)
}

/// A pairing code. It has no `Debug`, so that no log can show it.
pub struct Code(String);

impl Code {
    pub(super) fn read(answer: &Value) -> Option<Self> {
        answer["code"].as_str().filter(|code| code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())).map(|code| Self(code.to_owned()))
    }

    /// Only for the page's one-time event.
    pub fn digits(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    /// It names the group, also in a later connection.
    pub id: String,
    /// Only text to show: two groups can have the same.
    pub folder: String,
    /// Whether it can open in a window.
    pub web: bool,
    /// A window is connected, which `open` ends.
    pub connected: bool,
    /// Why it cannot open.
    pub why: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Groups {
    pub rows: Vec<Group>,
    /// How many groups are not in the list, because it is full.
    pub more: u64,
    /// Why the wanted group is not in the list. None too when the host does not say it, or says it in another way.
    pub missing: Option<Missing>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    NotRunning,
    /// It runs, but it did not answer in time.
    NoAnswer,
}

impl Groups {
    pub(super) fn read(answer: &Value) -> Option<Self> {
        let rows = answer["groups"].as_array().filter(|rows| rows.len() <= GROUPS_MAX)?;
        let row = |row: &Value| {
            Some(Group {
                id: row["id"].as_str().filter(|id| is_id(id))?.to_owned(),
                folder: plain(row["folder"].as_str()?, TEXT_CHARS),
                web: row["web"].as_bool()?,
                connected: row["connected"].as_bool()?,
                why: if row["why"].is_null() { None } else { Some(plain(row["why"].as_str()?, TEXT_CHARS)) },
            })
        };
        Some(Self {
            rows: rows.iter().map(row).collect::<Option<_>>()?,
            more: answer["more"].as_u64()?,
            missing: Missing::deserialize(&answer["missing"]).ok(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn starting_requires_an_id_or_one_of_the_fixed_errors() {
        let id = "0123456789abcdef";
        let read = |reply: Value| Start::read(reply.to_string().as_bytes());
        assert_eq!(read(json!({"id": id})), Start::Ready(id.into()));
        assert_eq!(read(json!({"id": id, "starting": true})), Start::Waiting(id.into()));
        for reply in [json!({"id": "short"}), json!({"starting": true}), json!({"id": id, "starting": false}), json!({"id": id, "starting": null})] {
            assert_eq!(read(reply), Start::Failed(String::new()));
        }
        assert_eq!(read(json!({"error":"request", "text":"Collab does not know this request."})), Start::OldHost);
        for kind in ["request", "unknown", "could_not_start"] {
            assert_eq!(read(json!({"error": kind, "text": "<i>`Text`\u{202e}"})), Start::Failed("<i>`Text`".into()));
        }
    }

    #[test]
    fn a_line_has_a_limit() {
        let mut input = &b"one\ntwo"[..];
        assert_eq!(read_line(&mut input).unwrap(), Some(Some(b"one\n".to_vec())));
        assert_eq!(read_line(&mut input).unwrap(), None, "the last line has no end");
        assert_eq!(read_line(&mut &vec![b'x'; LINE_MAX as usize + 1][..]).unwrap(), Some(None));
    }

    #[test]
    fn only_a_line_of_collab_is_the_hello() {
        for line in ["Welcome to ultra", "{}", "1", r#"{"v":1}"#, r#"{"v":"1","collab":"0.9.0"}"#, r#"{"v":1,"collab":"<b>"}"#, r#"{"v":1,"collab":""}"#] {
            assert!(hello(line.as_bytes()).is_none(), "{line}");
        }
        assert!(matches!(hello(br#"{"v":1,"collab":"0.9.0","new":true}"#), Some(Ok(()))));
        assert!(matches!(hello(br#"{"v":2,"collab":"3.0.0"}"#), Some(Err(Failure::OtherVersion(version))) if version == "3.0.0"));
    }

    #[test]
    fn a_wrong_field_refuses_the_whole_answer() {
        let row = json!({ "id": "0123456789abcdef", "folder": "/home/\u{202e}robin", "web": true, "connected": false, "why": null, "new": 1 });
        let list = |row: Value| Groups::read(&json!({ "groups": [row], "more": 2 }));
        let groups = list(row.clone()).unwrap();
        assert_eq!((groups.rows[0].folder.as_str(), groups.more), ("/home/robin", 2));
        for (field, value) in
            [("id", json!("../../etc")), ("id", json!(7)), ("folder", json!(null)), ("web", json!("yes")), ("connected", json!(null)), ("why", json!(false))]
        {
            let mut wrong = row.clone();
            wrong[field] = value;
            assert_eq!(list(wrong), None, "{field}");
        }
        assert_eq!(Groups::read(&json!({ "groups": vec![row; GROUPS_MAX + 1], "more": 0 })), None);
        assert_eq!(Groups::read(&json!({ "groups": [] })), None);

        let missing = |why: Value| Groups::read(&json!({ "groups": [], "more": 0, "missing": why })).unwrap().missing;
        assert_eq!([missing(json!("not_running")), missing(json!("no_answer"))], [Some(Missing::NotRunning), Some(Missing::NoAnswer)]);
        for other in [json!("<b>"), json!(null), json!(1), json!({ "not_running": 1 })] {
            assert_eq!(missing(other.clone()), None, "{other}");
        }
        assert_eq!(groups.missing, None);

        assert_eq!(Code::read(&json!({ "code": "012345" })).unwrap().digits(), "012345");
        for code in [json!("12345"), json!("1234567"), json!("12345a"), json!("１２"), json!(123456), json!("12345\n")] {
            assert!(Code::read(&json!({ "code": code })).is_none(), "{code}");
        }
        assert_eq!(proof(&json!({ "proof": "0".repeat(31) })), None);
        assert!(matches!(answer(br#"{"error":"open","text":"No\u001b[2J."}"#), Err(Failure::Refused(text)) if text == "No[2J."));
        for line in ["", "[", r#"{"error":1}"#, r#"{"error":"open"}"#] {
            assert!(matches!(answer(line.as_bytes()), Err(Failure::Answer)), "{line}");
        }
    }
}
