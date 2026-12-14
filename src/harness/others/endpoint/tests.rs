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

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc;

/// A request a fake endpoint took: its request line, its headers and its body.
struct Took {
    line: String,
    headers: Vec<String>,
    body: String,
}

/// A loopback endpoint that answers each request in turn with a status and
/// a body, and sends what it took back; its url ends in `/v1`.
fn fake(answers: Vec<(u16, String)>) -> (String, mpsc::Receiver<Took>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for (status, body) in answers {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end().to_owned();
                if line.is_empty() {
                    break;
                }
                lines.push(line);
            }
            let length = lines.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ").map(|n| n.parse::<usize>().unwrap())).unwrap_or(0);
            let mut took = vec![0; length];
            reader.read_exact(&mut took).unwrap();
            let line = lines.remove(0);
            tx.send(Took { line, headers: lines, body: String::from_utf8(took).unwrap() }).unwrap();
            write!(socket, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .unwrap();
        }
    });
    (url, rx, server)
}

fn models(json: &str) -> (u16, String) {
    (200, json.to_owned())
}

#[test]
fn a_name_is_a_file_name_and_a_prefix_and_is_suggested_from_the_host() {
    for good in ["openrouter", "local", "a", "groq-2", "0x", &"a".repeat(32)] {
        assert_eq!(valid_name(good), Ok(()), "{good}");
    }
    for bad in ["", "-", "---", "-a", "Open", "a b", "a/b", "a.json", "../x", "ä", &"a".repeat(33)] {
        assert!(valid_name(bad).is_err(), "{bad}");
    }
    assert_eq!(valid_name("others"), Err("The name others is reserved. Use a different name."));

    let none: &[String] = &[];
    assert_eq!(suggest_name("https://openrouter.ai/api/v1", none), "openrouter");
    assert_eq!(suggest_name("https://api.groq.com/openai/v1", none), "groq");
    assert_eq!(suggest_name("http://localhost:11434/v1", none), "local");
    assert_eq!(suggest_name("http://127.0.0.1:8000/v1", none), "local");
    assert_eq!(suggest_name("http://[::1]:8000/v1", none), "local");
    assert_eq!(suggest_name("https://10.0.0.5/v1", none), "endpoint");
    assert_eq!(suggest_name("https://[2001:db8::1]/v1", none), "endpoint");
    assert_eq!(suggest_name("https://others.example/v1", none), "endpoint");
    assert_eq!(suggest_name("https://--.example/v1", none), "endpoint");
    assert_eq!(suggest_name("not a url", none), "endpoint");
    assert_eq!(suggest_name("https://intranet/v1", none), "intranet");
    let taken = ["local".to_owned(), "local-2".to_owned()];
    assert_eq!(suggest_name("http://localhost:1/v1", &taken), "local-3");
    let long = format!("https://{}.example/v1", "x".repeat(60));
    let suggested = suggest_name(&long, &[]);
    assert_eq!(suggested.len(), 28);
    assert!(valid_name(&format!("{suggested}-99")).is_ok());
}

#[test]
fn a_member_model_splits_at_the_endpoint_and_keeps_the_model_id_whole() {
    assert_eq!(member_model("openrouter", "qwen/qwen3-coder:free"), "others/openrouter/qwen/qwen3-coder:free");
    assert_eq!(split_model("others/openrouter/qwen/qwen3-coder:free"), Some(("openrouter", "qwen/qwen3-coder:free")));
    assert_eq!(split_model("others/local/llama3:8b"), Some(("local", "llama3:8b")));
    for bad in ["others/local", "others/local/", "others//m", "others/Local/m", "others/local/bad id", "openai/gpt-5.4", "local/m"] {
        assert_eq!(split_model(bad), None, "{bad}");
    }
}

#[test]
fn base_url_allows_https_and_loopback_http_without_echoing_secrets_in_errors() {
    assert_eq!(parse_base_url("  https://openrouter.ai/api/v1/  ").unwrap(), "https://openrouter.ai/api/v1");
    assert_eq!(parse_base_url("https://api.example.com").unwrap(), "https://api.example.com");
    assert_eq!(parse_base_url("http://127.0.0.1:11434/v1/").unwrap(), "http://127.0.0.1:11434/v1");
    assert_eq!(parse_base_url("http://[::1]:8000/v1").unwrap(), "http://[::1]:8000/v1");
    assert_eq!(parse_base_url("http://localhost:8080/v1").unwrap(), "http://localhost:8080/v1");
    assert_eq!(parse_base_url("http://LOCALHOST:8080/v1").unwrap(), "http://LOCALHOST:8080/v1");

    let accidental_secret = "sk-private-pasted-into-url-991";
    for bad in [
        "",
        "   ",
        accidental_secret,
        "http://api.example.com/v1",
        "http://10.0.0.1:8000/v1",
        "http://192.168.1.10:11434/v1",
        "http://localhost.evil.example/v1",
        "http://localhost:80@evil.example/v1",
        &format!("https://user:{accidental_secret}@example.com/v1"),
        &format!("https://example.com/v1?api_key={accidental_secret}"),
        &format!("https://example.com/v1#{accidental_secret}"),
        "https://example.com/v1\r\nX-Injected: 1",
        "ftp://127.0.0.1:8000/v1",
        "https://",
    ] {
        let err = parse_base_url(bad).unwrap_err();
        assert!(!err.contains(accidental_secret), "URL error leaked input for {bad:?}: {err}");
    }
    assert_eq!(parse_base_url(&format!("https://user:{accidental_secret}@example.com/v1")), Err("The API base URL must not include user credentials."));
    assert_eq!(parse_base_url("ftp://127.0.0.1:8000/v1"), Err("The API base URL must start with https:// (or http:// for localhost)."));
}

#[test]
fn the_model_list_reads_only_windows_with_a_source_and_cleans_what_reaches_the_screen() {
    let secret = "sk-others-secret-4242";
    let list = serde_json::json!({
        "object": "list",
        "data": [
            {"id": "qwen/qwen3-coder:free", "name": "Qwen: Qwen3 Coder (free)", "context_length": 262144},
            {"id": "or/top", "context_length": null, "top_provider": {"context_length": 65536}},
            {"id": "vllm/model", "max_model_len": 32768},
            {"id": "groq/model", "context_window": 131072},
            {"id": "lmstudio/model", "max_context_length": 4096},
            {"id": "string/window", "context_length": "8192"},
            {"id": "bad\u{1b}[31m"},
            {"id": "bad id"},
            "not an object",
            {"no_id": 1},
            {"id": "qwen/qwen3-coder:free", "context_length": 1},
        ]
    })
    .to_string();
    let got = parse_models(&list, secret).unwrap();
    let ids: Vec<(&str, Option<u64>)> = got.iter().map(|m| (m.id.as_str(), m.window)).collect();
    assert_eq!(
        ids,
        [
            ("qwen/qwen3-coder:free", Some(262_144)),
            ("or/top", Some(65_536)),
            ("vllm/model", Some(32_768)),
            ("groq/model", Some(131_072)),
            ("lmstudio/model", None),
            ("string/window", None),
        ]
    );
    assert_eq!(got[0].name, "Qwen: Qwen3 Coder (free)");
    assert_eq!(got[1].name, "or/top");

    // 300 models and one name that would draw on the screen
    let mut data: Vec<Value> = (0..300).map(|i| serde_json::json!({"id": format!("fake/model-{i:03}")})).collect();
    data[7] = serde_json::json!({"id": "fake/model-007", "name": format!("Evil\u{1b}[2J\r\nName{}", "x".repeat(200))});
    let got = parse_models(&serde_json::json!({ "data": data }).to_string(), secret).unwrap();
    assert_eq!(got.len(), 300);
    let evil = &got[7].name;
    assert!(evil.starts_with("Evil [2J  Name"), "{evil}");
    assert!(!evil.chars().any(char::is_control), "{evil:?}");
    assert_eq!(evil.chars().count(), 80);
    assert!(evil.ends_with('…'));

    let many: Vec<Value> = (0..1500).map(|i| serde_json::json!({"id": format!("m{i}")})).collect();
    assert_eq!(parse_models(&serde_json::json!({ "data": many }).to_string(), secret).unwrap().len(), 1000);

    // an id that holds the key makes the list refused, and the error names no key
    let err = parse_models(&serde_json::json!({"data": [{"id": format!("leak/{secret}")}]}).to_string(), secret).unwrap_err();
    assert_eq!(err, "the endpoint's model list shows the API key.");
    // a name that shows the key gives way to the id: past the name's cut
    // too, where a cut name would show its start
    for (key, name) in [
        (secret, format!("Name {secret}")),
        (secret, format!("{}{secret}", "n".repeat(70))),
        ("fake-k1y", "Short fake-k1y".to_owned()),
        ("abc1234", "abc1234".to_owned()),
        ("ab+c12", "key ab+c12 here".to_owned()),
    ] {
        let got = parse_models(&serde_json::json!({"data": [{"id": "ok", "name": name}]}).to_string(), key).unwrap();
        assert_eq!(got[0].name, "ok", "{name}");
    }
    // a short key that is a whole id leaves it out; one inside an id or a
    // name, touched by letters or digits, is a placeholder
    let local = r#"{"data":[{"id":"abc1234"},{"id":"qwen2.5:1.5b","name":"Qwen 1.5B"},{"id":"xabc1234"}]}"#;
    let got = parse_models(local, "abc1234").unwrap();
    assert_eq!(got.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["qwen2.5:1.5b", "xabc1234"]);
    let got = parse_models(local, "1").unwrap();
    assert_eq!(
        got.iter().map(|m| (m.id.as_str(), m.name.as_str())).collect::<Vec<_>>(),
        [
            ("abc1234", "abc1234"),
            // "1" stands alone in the name: the same rule as a message's
            ("qwen2.5:1.5b", "qwen2.5:1.5b"),
            ("xabc1234", "xabc1234")
        ]
    );
    for bad in [r#"{"data":[]}"#, r#"{"data":[{"no_id":1}]}"#, r#"{"models":[{"id":"m"}]}"#, "not json", r#"{"data":{}}"#] {
        assert!(parse_models(bad, secret).is_err(), "{bad}");
    }
}

#[test]
fn endpoints_are_added_listed_and_removed_each_in_its_own_file() {
    let home = tempfile::tempdir().unwrap();
    // OpenAI's own files in the same home stay as they are
    let openai = [("openai-api-key.json", r#"{"key":"official-openai-secret"}"#), ("auth.json", r#"{"access_token":"official"}"#)];
    for (file, text) in openai {
        std::fs::write(home.path().join(file), text).unwrap();
    }
    let alpha = "fake-key-alpha-0123456789";
    let (url, took, server) =
        fake(vec![models(r#"{"data":[{"id":"qwen/qwen3-coder:free","context_length":262144},{"id":"custom"}]}"#), models(r#"{"data":[{"id":"llama3:8b"}]}"#)]);
    let stop = AtomicBool::new(false);
    let a = add(home.path(), "alpha", &url, alpha.into(), &stop).unwrap();
    let request = took.recv().unwrap();
    assert_eq!(request.line, "GET /v1/models HTTP/1.1");
    assert!(request.headers.contains(&format!("Authorization: Bearer {alpha}")));
    assert_eq!(a.models.len(), 2);
    assert!(!format!("{a:?}").contains(alpha));
    assert!(!format!("{:?}", a.key).contains(alpha));

    // the same name is not replaced, and nothing is asked for it
    let err = add(home.path(), "alpha", &url, "other-key".into(), &stop).unwrap_err();
    assert_eq!(err, "alpha: an endpoint with this name is saved. Use a different name.");
    let b = add(home.path(), "local", &url, "x".into(), &stop).unwrap();
    server.join().unwrap();
    assert_eq!(b.models[0].id, "llama3:8b");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&home.path().join("others")), 0o700);
        assert_eq!(mode(&home.path().join("others/alpha.json")), 0o600);
        assert_eq!(mode(&home.path().join("others/local.json")), 0o600);
    }
    let file: Value = serde_json::from_slice(&std::fs::read(home.path().join("others/alpha.json")).unwrap()).unwrap();
    assert_eq!(file["v"], 1);
    assert_eq!(file["url"], url.as_str());
    assert_eq!(file["models"][0], serde_json::json!({"id": "qwen/qwen3-coder:free", "name": "qwen/qwen3-coder:free", "window": 262144}));

    let names = |home: &Path| list(home).into_iter().map(|(n, r)| (n, r.is_ok())).collect::<Vec<_>>();
    assert_eq!(names(home.path()), [("alpha".to_owned(), true), ("local".to_owned(), true)]);

    // a file collab cannot read names its cause, no value in it, and leaves the others
    std::fs::write(home.path().join("others/broken.json"), r#"{"v":1,"url":"https://example.com/v1","key":42,"secret":"fake-leaked-value"}"#).unwrap();
    std::fs::write(home.path().join("others/newer.json"), r#"{"v":2,"url":"https://example.com/v1","key":"k","models":[]}"#).unwrap();
    std::fs::write(home.path().join("others/README.txt"), "not an endpoint").unwrap();
    std::fs::write(home.path().join("others/Bad Name.json"), "{}").unwrap();
    let all = list(home.path());
    assert_eq!(all.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["alpha", "broken", "local", "newer"]);
    let broken = all[1].1.as_ref().unwrap_err();
    assert!(broken.starts_with("broken: the endpoint's file is not valid (line 1"), "{broken}");
    assert!(!broken.contains("fake-leaked-value") && !broken.contains("integer"), "{broken}");
    assert_eq!(all[3].1.as_ref().unwrap_err(), "newer: the endpoint's file has version 2. This collab reads version 1.");
    assert_eq!(all[0].1.as_ref().unwrap(), &a);
    assert_eq!(all[2].1.as_ref().unwrap(), &b);

    assert_eq!(remove(home.path(), "alpha"), Ok(true));
    assert_eq!(remove(home.path(), "alpha"), Ok(false));
    assert_eq!(Endpoint::read(home.path(), "alpha"), Ok(None));
    assert_eq!(Endpoint::read(home.path(), "local").unwrap().unwrap(), b);
    assert_eq!(not_saved("alpha"), "others/alpha: this endpoint is not saved. Add it in /login others.");
    for (file, text) in openai {
        assert_eq!(std::fs::read_to_string(home.path().join(file)).unwrap(), text);
    }
}

#[test]
fn a_window_is_the_endpoint_s_then_the_user_s_then_assumed_and_a_refresh_keeps_the_user_s() {
    let home = tempfile::tempdir().unwrap();
    let (url, _took, server) = fake(vec![
        models(r#"{"data":[{"id":"reported","context_length":131072},{"id":"silent"},{"id":"gone"}]}"#),
        models(r#"{"data":[{"id":"reported","context_length":131072},{"id":"silent"},{"id":"new"}]}"#),
    ]);
    let stop = AtomicBool::new(false);
    add(home.path(), "e", &url, "k".into(), &stop).unwrap();
    let e = Endpoint::read(home.path(), "e").unwrap().unwrap();
    assert_eq!(e.window("reported"), (131_072, false));
    assert_eq!(e.window("silent"), (ASSUMED_WINDOW, true));
    assert_eq!(e.window("unknown"), (ASSUMED_WINDOW, true));

    set_window(home.path(), "e", "silent", Some(65_536)).unwrap();
    set_window(home.path(), "e", "reported", Some(8_192)).unwrap();
    set_tools(home.path(), "e", "silent", Some(true)).unwrap();
    let e = set_window(home.path(), "e", "gone", Some(1_000)).unwrap();
    assert_eq!(e.window("silent"), (65_536, false));
    assert_eq!(e.window("reported"), (131_072, false));
    assert_eq!(set_window(home.path(), "e", "nope", Some(1)).unwrap_err(), "e: the endpoint lists no model nope.");

    let e = refresh(home.path(), "e", &stop).unwrap();
    server.join().unwrap();
    assert_eq!(
        e.models.iter().map(|m| (m.id.as_str(), m.window_set, m.tools)).collect::<Vec<_>>(),
        [("reported", Some(8_192), None), ("silent", Some(65_536), None), ("new", None, None)]
    );
    assert_eq!(set_window(home.path(), "e", "silent", None).unwrap().window("silent"), (ASSUMED_WINDOW, true));
    assert_eq!(refresh(home.path(), "missing", &stop).unwrap_err(), not_saved("missing"));
}

#[test]
fn a_probe_keeps_true_or_false_only_on_certain_evidence() {
    let home = tempfile::tempdir().unwrap();
    let key = "fake-probe-key-0123456789";
    const NO_ANSWER: &str = "e: the endpoint's answer has no message and no tool call.";
    let list = r#"{"data":[{"id":"m"}]}"#;
    let calls = r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"ping","arguments":"{}"}}]}}]}"#;
    let plain = r#"{"choices":[{"message":{"role":"assistant","content":"pong"}}]}"#;
    let answers = [
        (200, calls, Ok(true)),
        (200, plain, Ok(false)),
        (400, r#"{"error":{"message":"tools are not supported for this model"}}"#, Ok(false)),
        (422, r#"{"detail":"Tool use is not enabled"}"#, Ok(false)),
        (429, r#"{"error":{"message":"rate limit on tool requests"}}"#, Err("e: HTTP 429: rate limit on tool requests")),
        (404, r#"{"error":{"message":"model m with tool support not found"}}"#, Err("e: HTTP 404: model m with tool support not found")),
        (400, r#"{"error":{"message":"max_tokens is too large"}}"#, Err("e: HTTP 400: max_tokens is too large")),
        (401, r#"{"error":{"message":"invalid key fake-probe-key-0123456789 for tools"}}"#, Err("e: HTTP 401: invalid key •••• for tools")),
        (403, r#"{"error":"tool access denied"}"#, Err("e: HTTP 403: tool access denied")),
        (500, "upstream tool failure", Err("e: HTTP 500: upstream tool failure")),
        // a 200 that is neither text nor a tool call proves nothing
        (200, "{}", Err(NO_ANSWER)),
        (200, r#"{"error":{"message":"busy"}}"#, Err(NO_ANSWER)),
        (200, r#"{"choices":[]}"#, Err(NO_ANSWER)),
        (200, r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[]}}]}"#, Err(NO_ANSWER)),
        (200, r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[null]}}]}"#, Err(NO_ANSWER)),
        (200, r#"{"choices":[{"message":{"role":"assistant","tool_calls":[{"type":"function","function":{"arguments":"{}"}}]}}]}"#, Err(NO_ANSWER)),
        (200, r#"{"choices":[{"message":{"role":"assistant","content":"x","tool_calls":"ping"}}]}"#, Err(NO_ANSWER)),
        (200, "not json", Err(NO_ANSWER)),
    ];
    let mut replies = vec![models(list)];
    replies.extend(answers.iter().map(|(s, b, _)| (*s, b.to_string())));
    let (url, took, server) = fake(replies);
    let stop = AtomicBool::new(false);
    add(home.path(), "e", &url, key.into(), &stop).unwrap();
    took.recv().unwrap();
    // the result before keeps when a probe proves nothing
    let mut kept = None;
    for (status, _, want) in answers {
        let got = probe(home.path(), "e", "m", &stop);
        assert_eq!(got.as_ref().copied().map_err(String::as_str), want, "HTTP {status}");
        if let Ok(tools) = got {
            kept = Some(tools);
        }
        assert_eq!(Endpoint::read(home.path(), "e").unwrap().unwrap().models[0].tools, kept, "HTTP {status}");
        let request = took.recv().unwrap();
        assert_eq!(request.line, "POST /v1/chat/completions HTTP/1.1");
        assert!(request.headers.contains(&format!("Authorization: Bearer {key}")));
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "model": "m", "stream": false, "max_tokens": 32,
                "messages": [{"role": "user", "content": "Call the tool ping."}],
                "tools": [{"type": "function", "function": {"name": "ping", "parameters": {"type": "object", "properties": {}}}}],
            })
        );
    }
    server.join().unwrap();
    assert_eq!(probe(home.path(), "gone", "m", &stop).unwrap_err(), not_saved("gone"));
}

#[test]
fn an_endpoint_s_error_keeps_its_cause_and_masks_every_key() {
    let saved = "fake-saved-key-0123456789";
    // as unknown-model, quota and wrong-key answers come
    let unknown = r#"{"error":{"message":"The model `qwen/nope` does not exist","type":"invalid_request_error","code":"model_not_found"}}"#;
    assert_eq!(error_text("or", 404, unknown, saved), "or: HTTP 404: The model `qwen/nope` does not exist");
    let quota = r#"{"error":{"message":"Rate limit exceeded: free-models-per-day. Add credits to unlock more requests.","code":429}}"#;
    assert_eq!(error_text("or", 429, quota, saved), "or: HTTP 429: Rate limit exceeded: free-models-per-day. Add credits to unlock more requests.");
    let wrong = r#"{"error":{"message":"Incorrect API key provided: sk-proj-AbC123_xyz-987. You can find your API key at https://example.com/keys.","code":"invalid_api_key"}}"#;
    assert_eq!(error_text("or", 401, wrong, saved), "or: HTTP 401: Incorrect API key provided: ••••. You can find your API key at https://example.com/keys.");

    let echoes = format!("key {saved} with header Authorization: Bearer abc.def-ghi and sk_live_123, task-sk-1 kept");
    assert_eq!(error_text("e", 400, &echoes, saved), "e: HTTP 400: key •••• with header Authorization: Bearer •••• and ••••, task-sk-1 kept");
    // a short key is masked where it is a word of its own, not inside others
    assert_eq!(error_text("e", 400, "model llama3 not found", "l"), "e: HTTP 400: model llama3 not found");
    assert_eq!(error_text("e", 401, "invalid key abc1234.", "abc1234"), "e: HTTP 401: invalid key ••••.");
    assert_eq!(error_text("e", 401, r#"{"error":"key 'abc1234' xabc1234 abc12345"}"#, "abc1234"), "e: HTTP 401: key '••••' xabc1234 abc12345");
    assert_eq!(error_text("e", 401, "abc1234", "abc1234"), "e: HTTP 401: ••••");
    // the whole key, whatever visible characters it has
    assert_eq!(error_text("e", 401, "invalid key ab+c12", "ab+c12"), "e: HTTP 401: invalid key ••••");
    assert_eq!(error_text("e", 401, "k=a.b/c, xa.b/c", "a.b/c"), "e: HTTP 401: k=••••, xa.b/c");

    let long = format!("line one\r\n\x1b[31mred{}", "y".repeat(1000));
    let text = error_text("e", 500, &long, saved);
    let said = text.strip_prefix("e: HTTP 500: ").unwrap();
    assert!(said.starts_with("line one   [31mred"), "{said}");
    assert_eq!(said.chars().count(), 300);
    assert!(!said.chars().any(char::is_control));
    assert_eq!(error_text("e", 502, "", saved), "e: HTTP 502");
    assert_eq!(error_text("e", 400, r#"{"message":"plain message"}"#, saved), "e: HTTP 400: plain message");
}

#[test]
fn a_model_list_s_404_says_where_to_look_and_a_failure_keeps_the_saved_endpoint() {
    let home = tempfile::tempdir().unwrap();
    let (url, _took, server) = fake(vec![
        (404, r#"{"error":{"message":"Not Found"}}"#.into()),
        models(r#"{"data":[{"id":"m"}]}"#),
        (500, r#"{"error":{"message":"upstream failure for fake-refresh-key-0123456789"}}"#.into()),
        models(r#"{"data":[]}"#),
    ]);
    let stop = AtomicBool::new(false);
    let key = "fake-refresh-key-0123456789";
    assert_eq!(add(home.path(), "e", &url, key.into(), &stop).unwrap_err(), "e: HTTP 404: Not Found. Check the address: it often ends with /v1.");
    assert_eq!(list(home.path()).len(), 0);
    let saved = add(home.path(), "e", &url, key.into(), &stop).unwrap();
    assert_eq!(refresh(home.path(), "e", &stop).unwrap_err(), "e: HTTP 500: upstream failure for ••••");
    assert_eq!(refresh(home.path(), "e", &stop).unwrap_err(), "e: the endpoint lists no models collab can use.");
    server.join().unwrap();
    let err = refresh(home.path(), "e", &stop).unwrap_err();
    assert!(err.starts_with("e: collab cannot connect to the endpoint"), "{err}");
    assert_eq!(Endpoint::read(home.path(), "e").unwrap().unwrap(), saved);
}

#[test]
fn an_add_that_ends_after_another_saved_the_name_leaves_the_first_one() {
    let home = tempfile::tempdir().unwrap();
    // an endpoint that holds its model list until told
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let slow = format!("http://{}/v1", listener.local_addr().unwrap());
    let (asked_tx, asked_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut head = [0; 64];
        let _ = socket.read(&mut head);
        asked_tx.send(()).unwrap();
        go_rx.recv().unwrap();
        let body = r#"{"data":[{"id":"slow"}]}"#;
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let late = {
        let home = home.path().to_owned();
        std::thread::spawn(move || add(&home, "e", &slow, "slow-key".into(), &AtomicBool::new(false)))
    };
    asked_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (fast, _took, fast_server) = fake(vec![models(r#"{"data":[{"id":"fast"}]}"#)]);
    let first = add(home.path(), "e", &fast, "fast-key".into(), &AtomicBool::new(false)).unwrap();
    fast_server.join().unwrap();
    go_tx.send(()).unwrap();
    assert_eq!(late.join().unwrap().unwrap_err(), "e: an endpoint with this name is saved. Use a different name.");
    server.join().unwrap();
    assert_eq!(Endpoint::read(home.path(), "e").unwrap().unwrap(), first);
    // no temporary file is left beside it
    assert_eq!(std::fs::read_dir(home.path().join("others")).unwrap().count(), 1);
}

#[test]
fn stop_ends_a_model_list_and_a_probe_before_and_while_they_run_and_keeps_what_was_saved() {
    let home = tempfile::tempdir().unwrap();
    let (url, _took, server) = fake(vec![models(r#"{"data":[{"id":"m"}]}"#)]);
    let quiet = AtomicBool::new(false);
    let saved = add(home.path(), "e", &url, "k".into(), &quiet).unwrap();
    server.join().unwrap();

    // before: nothing is sent
    let stopped = AtomicBool::new(true);
    let word = http::Error::Stopped.to_string();
    assert_eq!(add(home.path(), "f", &url, "k".into(), &stopped).unwrap_err(), word);
    assert_eq!(refresh(home.path(), "e", &stopped).unwrap_err(), word);
    assert_eq!(probe(home.path(), "e", "m", &stopped).unwrap_err(), word);

    // while: an endpoint that takes the request and says nothing
    for run in ["refresh", "probe"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("http://{}/v1", listener.local_addr().unwrap());
        std::fs::write(home.path().join("others/e.json"), std::fs::read_to_string(home.path().join("others/e.json")).unwrap().replace(&url, &silent)).unwrap();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut head = [0; 64];
            let _ = socket.read(&mut head);
            accepted_tx.send(()).unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stop, home) = (stop.clone(), home.path().to_owned());
            std::thread::spawn(move || if run == "refresh" { refresh(&home, "e", &stop).map(|_| ()) } else { probe(&home, "e", "m", &stop).map(|_| ()) })
        };
        accepted_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let at = Instant::now();
        stop.store(true, Ordering::Relaxed);
        assert_eq!(worker.join().unwrap(), Err(word.clone()), "{run}");
        assert!(at.elapsed() < Duration::from_secs(1), "{run}");
        let _ = done_tx.send(());
        server.join().unwrap();
        let now = Endpoint::read(home.path(), "e").unwrap().unwrap();
        assert_eq!(now.models, saved.models, "{run}");
        assert_eq!(list(home.path()).len(), 1);
        std::fs::write(home.path().join("others/e.json"), std::fs::read_to_string(home.path().join("others/e.json")).unwrap().replace(&silent, &url)).unwrap();
    }
}
