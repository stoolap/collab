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

fn decoded(tool: &str, pieces: impl IntoIterator<Item = impl AsRef<str>>) -> (String, usize) {
    let mut call = PartialCall::new(tool);
    let mut code = String::new();
    let mut ends = 0;
    for piece in pieces {
        call.feed(piece.as_ref());
        let AgentEvent::Preview(Preview::Call { text, .. }) = call.preview("w", tool.into(), false) else { unreachable!() };
        code.push_str(&text.text);
        ends += usize::from(text.end);
    }
    (code, ends)
}

#[test]
fn source_decodes_escapes_even_when_split_into_single_bytes() {
    let script = r#"{"content":"a\t\b\f\r\n\u0042\u2603\uD83D\uDE80\\\"\/","file_path":"f.rs"}"#;
    let expected = ("a\t\x08\x0c\r\nB☃🚀\\\"/".to_owned(), 1);
    assert_eq!(decoded("Write", [script]), expected);
    assert_eq!(decoded("Write", (0..script.len()).map(|i| &script[i..i + 1])), expected);
    for seed in 1..20 {
        let (mut offset, mut state) = (0, seed as u32);
        let chunks = std::iter::from_fn(|| {
            if offset == script.len() {
                return None;
            }
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let next = (offset + (state % 13) as usize + 1).min(script.len());
            let chunk = &script[offset..next];
            offset = next;
            Some(chunk)
        });
        assert_eq!(decoded("Write", chunks), expected);
    }
    let raw = r#"{"content":"snow ☃"}"#;
    assert_eq!(decoded("Write", raw.char_indices().map(|(i, c)| &raw[i..i + c.len_utf8()])), ("snow ☃".into(), 1));
    assert_eq!(decoded("Write", [r#"{"content":"\ud8"#, r#"00x\udc00\ud800"}"#]), ("�x��".into(), 1));
    assert_eq!(decoded("Write", [r#"{"content":"before \ud800"#]), ("before ".into(), 0));
}

fn bytes(s: &str) -> impl Iterator<Item = &str> {
    (0..s.len()).map(move |i| &s[i..i + 1])
}

#[test]
fn an_edits_lines_leave_with_their_signs_and_end_once_both_sides_closed() {
    let edit = serde_json::json!({ "file_path": "a.rs", "old_string": "a\nb", "new_string": "c\n", "replace_all": false }).to_string();
    assert_eq!(decoded("Edit", bytes(&edit)), ("-a\n-b\n+c\n".into(), 1));
    assert_eq!(decoded("Edit", [edit.as_str()]), ("-a\n-b\n+c\n".into(), 1));
    // the model may write the new text first: the old one still shows
    let mut call = PartialCall::new("Edit");
    let mut text = String::new();
    for piece in [r#"{"new_string":"x","#, r#""file_path":"a.rs","old_string":"y\n"}"#] {
        call.feed(piece);
        let AgentEvent::Preview(Preview::Call { text: t, .. }) = call.preview("e", "Edit".into(), false) else { unreachable!() };
        assert_eq!(t.end, piece.contains("old_string"), "{piece}");
        text.push_str(&t.text);
    }
    assert_eq!(text, "+x\n-y\n");
    // a pure deletion ends with its removed lines
    let delete = r#"{"file_path":"a.rs","old_string":"gone\n","new_string":""}"#;
    assert_eq!(decoded("Edit", bytes(delete)), ("-gone\n".into(), 1));
    assert_eq!(decoded("Edit", [r#"{"old_string":"a\u000Ab"}"#]), ("-a\n-b\n".into(), 0));
    // an insertion: no old text
    let insert = r#"{"file_path":"a.rs","old_string":"","new_string":"new\n"}"#;
    assert_eq!(decoded("Edit", bytes(insert)), ("+new\n".into(), 1));
}

/// The card's count is the new lines of an edit, as they come.
#[test]
fn an_edit_counts_its_new_lines_as_they_come() {
    let mut call = PartialCall::new("Edit");
    call.feed(r#"{"file_path":"a.rs","old_string":"x\ny\n","new_string":"o"#);
    assert_eq!(call.lines(), 1);
    assert!(call.feed(r#"ne\ntw"#));
    assert_eq!(call.lines(), 2);
    call.feed(r#"o\n"}"#);
    assert_eq!(call.lines(), 2);
}

/// A MultiEdit's edits, each side in the order it comes, and a
/// NotebookEdit's new cell; no other key shows.
#[test]
fn a_multiedits_edits_and_a_notebooks_new_cell_leave_signed() {
    let multi =
        r#"{"file_path":"a.rs","edits":[{"old_string":"a","new_string":"b\nc","replace_all":true},{"new_string":"d\n","old_string":"e"}],"old_string":"top"}"#;
    assert_eq!(decoded("MultiEdit", bytes(multi)), ("-a\n+b\n+c\n+d\n-e\n".into(), 1));
    let mut call = PartialCall::new("MultiEdit");
    call.feed(multi);
    assert_eq!((call.path(), call.lines()), (Some("a.rs"), 3));
    // the list not closed yet: no end
    let open = &multi[..multi.find("}]").unwrap() + 1];
    assert_eq!(decoded("MultiEdit", [open]).1, 0);

    let cell = r#"{"notebook_path":"n.ipynb","cell_id":"c1","new_source":"import os\nprint(1)","cell_type":"code","edit_mode":"replace"}"#;
    assert_eq!(decoded("NotebookEdit", bytes(cell)), ("+import os\n+print(1)\n".into(), 1));
    let mut call = PartialCall::new("NotebookEdit");
    call.feed(cell);
    assert_eq!((call.path(), call.lines()), (Some("n.ipynb"), 2));

    // replace_all, another key, a nested list in an Edit: nothing
    let edit = r#"{"replace_all":true,"description":"old_string","edits":[{"old_string":"nested"}],"new_string":"shown"}"#;
    assert_eq!(decoded("Edit", [edit]).0, "+shown\n");
    assert_eq!(decoded("Write", [r#"{"old_string":"x","new_string":"y","new_source":"z"}"#]), (String::new(), 0));
}

/// Cut or broken JSON: what is whole shows, nothing panics.
#[test]
fn a_cut_or_broken_edit_shows_only_its_own_text() {
    assert_eq!(decoded("Edit", bytes(r#"{"file_path":"a.rs","old_string":"a\nb\u00"#)), ("-a\n-b".into(), 0));
    for bad in [r#"{"old_string":}}]]"x"\"#, r#"]]{"edits":"old_string"}"#, r#"{"edits":[[{"old_string":"deep"}]]}"#] {
        for tool in ["Edit", "MultiEdit", "NotebookEdit"] {
            assert_eq!(decoded(tool, bytes(bad)).0, "", "{tool} {bad}");
        }
    }
}

#[test]
fn an_updates_lines_leave_signed_and_its_preview_ends_at_the_next_file() {
    let patch = |body: &str| serde_json::json!({ "patch": format!("*** Begin Patch\n*** Update File: a.rs\n{body}") }).to_string();
    let update = patch("*** Move to: b.rs\n@@ fn a()\n keep\n-old\n\n+new\n*** End of File\n-last\n*** Update File: c.rs\n-hidden\n*** End Patch\n");
    assert_eq!(decoded("apply_patch", bytes(&update)), (" keep\n-old\n \n+new\n-last\n".into(), 1));
    let ends = patch("-x\n*** End Patch\n");
    assert_eq!(decoded("apply_patch", bytes(&ends)), ("-x\n".into(), 1));
    let delete = r#"{"patch":"*** Begin Patch\n*** Delete File: a.rs\n*** End Patch\n"}"#;
    assert_eq!(decoded("apply_patch", bytes(delete)), (String::new(), 1));
}

#[test]
fn only_write_content_and_an_add_files_first_source_leave_the_reader() {
    assert_eq!(decoded("mcp__example__anything", [r#"{"content":"hidden"}"#]), (String::new(), 0));
    let input = r#"{"before":[{"content":"nested"}],"content":"shown","content":"a duplicate"}"#;
    assert_eq!(decoded("Write", [input]), ("shown".into(), 1));
    let patch = r#"{"patch":"*** Begin Patch\n*** Add File: first.rs\n+first\n+\n+line\n*** Add File: later.rs\n+hidden\n*** End Patch"}"#;
    assert_eq!(decoded("apply_patch", (0..patch.len()).map(|i| &patch[i..i + 1])), ("first\n\nline\n".into(), 1));
    assert_eq!(decoded("mcp__example__anything", [patch]), (String::new(), 0));
    let update = r#"{"patch":"*** Begin Patch\n*** Update File: first.rs\n+shown\n*** Add File: later.rs\n+hidden\n*** End Patch"}"#;
    assert_eq!(decoded("apply_patch", [update]), ("+shown\n".into(), 1));
}
