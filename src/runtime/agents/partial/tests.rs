use super::*;

fn fed(pieces: &[&str]) -> PartialCall {
    let mut call = PartialCall::default();
    for p in pieces {
        call.feed(p);
    }
    call
}

#[test]
fn a_path_shows_only_once_its_value_is_whole() {
    let mut call = PartialCall::default();
    assert!(!call.feed(r#"{"file_path":"/w/src/ma"#));
    assert_eq!(call.path(), None);
    assert!(call.feed(r#"in.rs","content":""#));
    assert_eq!(call.path(), Some("/w/src/main.rs"));
}

#[test]
fn the_lines_of_the_text_count_as_its_pieces_come() {
    let mut call = fed(&[r#"{"file_path":"a.txt","content":"one\"#, r#"ntwo\n"#]);
    assert_eq!(call.lines(), 2);
    assert!(call.feed("three"));
    assert_eq!(call.lines(), 3);
    assert!(!call.feed(" more"));
    assert!(!call.feed(r#""}"#));
    assert_eq!(call.lines(), 3);
}

/// The count is the finished card's "+N", its text's `lines()` (as
/// `tui::render::edit_diff` counts a Write): a file that ends with a line
/// break has as many lines as one that does not.
#[test]
fn the_count_is_the_finished_cards_whether_the_file_ends_with_a_line_break_or_not() {
    for content in ["a\nb\nc\n", "a\nb\nc", "a\\nb\n\\\\n\nc", "a\n\n"] {
        let input = serde_json::json!({ "file_path": "f.txt", "content": content }).to_string();
        let mut call = PartialCall::default();
        // a byte a piece: every escape split across pieces
        for i in 0..input.len() {
            call.feed(&input[i..i + 1]);
        }
        assert_eq!(call.lines(), content.lines().count(), "{content:?}");
    }
}

#[test]
fn a_key_or_quote_inside_the_text_is_text() {
    let call = fed(&[r#"{"content":"\"file_path\":\"x\"\n","file_path":"real.rs"}"#]);
    assert_eq!(call.path(), Some("real.rs"));
    assert_eq!(call.lines(), 1);
}

#[test]
fn a_path_escape_split_across_pieces_decodes_whole() {
    let call = fed(&[r#"{"file_path":"a\"#, r#"u00e7\"#, r#"\b.rs""#]);
    assert_eq!(call.path(), Some("aç\\b.rs"));
}

#[test]
fn nested_values_and_other_keys_say_nothing() {
    let call = fed(&[r#"{"edits":[{"file_path":"no.rs","content":"a\nb"}],"command":"rm -rf x\n"}"#]);
    assert_eq!(call.path(), None);
    assert_eq!(call.lines(), 0);
}

#[test]
fn broken_input_does_not_panic_and_shows_no_path() {
    for bad in [r#"}}]]"x":"#, r#"{"file_path":"\ud800"}"#, r#"{"file_path":""}"#, "\\\\\\\"", r#"{"file_path":"#] {
        assert_eq!(fed(&[bad]).path(), None, "{bad}");
    }
}

#[test]
fn a_patch_names_its_first_file_and_counts_the_lines_it_adds() {
    let patch = "*** Begin Patch\n*** Add File: src/new.rs\n+fn a() {}\n+\n+fn b() {}\n*** Update File: src/old.rs\n@@\n-x\n+y\n*** End Patch\n";
    let input = serde_json::json!({ "patch": patch }).to_string();
    let mut call = PartialCall::default();
    let header = input.find("src/new.rs").unwrap();
    call.feed(&input[..header + 4]);
    assert_eq!((call.path(), call.patch_tool()), (None, None), "the header line is not whole");
    for i in header + 4..input.len() {
        call.feed(&input[i..i + 1]);
    }
    assert_eq!((call.path(), call.patch_tool(), call.lines()), (Some("src/new.rs"), Some("Write"), 4));
    let update = fed(&[r#"{"patch":"*** Begin Patch\n*** Update File: a.rs\n@@\n+b"}"#]);
    assert_eq!((update.path(), update.patch_tool(), update.lines()), (Some("a.rs"), Some("Edit"), 1));
}
