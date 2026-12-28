// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use serde_json::{Value, json};

use super::*;

#[test]
fn managed_browser_shot_is_one_mcp_image_and_survives_redelivery() {
    if !crate::browser::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let paths = Paths::new(root.path().to_owned(), root.path().join("sock"));
    std::fs::write(
        root.path().join("fixture.html"),
        r#"<!doctype html><button onclick="this.nextElementSibling.textContent = ++window.clicks">Click</button><p>0</p><script>window.clicks=0</script>"#,
    )
    .unwrap();
    let (hub, server) = start(&paths).unwrap();
    let socket = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&socket, Some(Duration::from_secs(6))).unwrap();
    let mut writer = ipc::clone(&socket).unwrap();
    writeln!(writer, "collab-hello ann managed visual").unwrap();
    let mut reader = BufReader::new(socket);
    let mut invoke = |id: u64, tool: &str, steps: Value| {
        let params = json!({"name":"browser", "arguments":{"steps":steps}, "_meta":{"claudecode/toolUseId":tool}});
        writeln!(writer, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params})).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id);
        reply["result"].clone()
    };
    let steps = json!([{"op":"open","file":"fixture.html"}, {"op":"click","target":"button"}, {"op":"read","target":"p"}, {"op":"shot"}]);
    let answer = invoke(1, "fixture", steps.clone());
    assert_ne!(answer["isError"], true, "{}", answer["content"][0]);
    let content = answer["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.contains("2. click:") && text.contains("3. read: Section text:\n1") && text.contains("4. shot:"), "{text}");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/jpeg");
    crate::browser::assert_jpeg_reply(content[1]["data"].as_str().unwrap(), text, "Viewport");
    assert!(invoke(2, "fixture", steps) == answer, "Redelivery changed the kept result");
    let count = invoke(3, "count", json!([{"op":"eval","js":"window.clicks"}]));
    assert!(count["content"][0]["text"].as_str().unwrap().starts_with("1. eval: 1"));

    let plan = crate::platform::paths::planning_file(&paths.data, "ann");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "").unwrap();
    let shot = invoke(4, "plan-shot", json!([{"op":"shot"}]));
    assert_eq!(shot["content"][1]["mimeType"], "image/jpeg");

    let partial = invoke(5, "shot-then-error", json!([{"op":"shot"}, {"op":"read","target":"#missing"}]));
    assert_eq!(partial["isError"], true);
    let text = partial["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("1. shot:") && text.contains("2. read:"), "{text}");
    assert_eq!(partial["content"][1]["mimeType"], "image/jpeg");

    std::fs::remove_file(plan).unwrap();
    let long = invoke(
        6,
        "long-shot",
        json!([
            {"op":"eval","js":"document.documentElement.style.overflow = 'hidden'; document.body.style.cssText = 'margin: 0; min-height: 8000px'; 'x'.repeat(13000)"},
            {"op":"shot","full":true},
            {"op":"read","target":"#missing"}
        ]),
    );
    assert_eq!(long["isError"], true);
    let content = long["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.len() <= 12_000 && text.ends_with("[Output cut.]"));
    let shot = text.lines().find(|line| line.starts_with("2. shot:")).expect("The image must keep its step line");
    assert_eq!(shot, "2. shot: Full 640 × 1568 px at 0.500×; cropped to 1280 × 3136 of 1280 × 8000 CSS px. Chromium may send a resize event for this capture.");
    assert!(text.contains("\n3. read:"));
    assert_eq!(content[1]["mimeType"], "image/jpeg");
    crate::browser::assert_jpeg_reply(content[1]["data"].as_str().unwrap(), shot, "Full");

    let (pid, profile) = hub.personal_mcp.browser.process("ann").unwrap();
    drop(reader);
    drop(writer);
    server.close().unwrap();
    assert!(!profile.exists() && !Path::new("/proc").join(pid.to_string()).exists());
}
