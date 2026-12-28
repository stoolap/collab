use super::*;

fn refusal(body: &str) -> String {
    format!("HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{body}", body.len())
}

fn raw_input(request: &Value) -> Vec<String> {
    #[derive(Deserialize)]
    struct RawInput {
        input: Vec<Box<RawValue>>,
    }
    texts(&serde_json::from_str::<RawInput>(request["_raw"].as_str().unwrap()).unwrap().input)
}

#[test]
fn a_billed_bad_image_is_not_sent_again() {
    let (_data, dir) = worktree();
    std::fs::write(dir.join("s.png"), b"\x89PNG\r\n\x1a\none").unwrap();
    std::fs::write(dir.join("ok.png"), b"\x89PNG\r\n\x1a\ntwo").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", temp.path().join("db").display());
    let db = stoolap::Database::open(&dsn).unwrap();
    store::init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    store.prompt_set("s1", "Work.", Some(specs(&[], true, false).get())).unwrap();
    // The Responses SDK lists invalid_image_format. Its use in an HTTP
    // 400 body is synthetic, not a recording of the billed API.
    let refused = refusal(r#"{"error":{"code":"invalid_image_format","param":"input[3].output[0].image_url"}}"#);
    let view = calls("c1", "view_image", serde_json::json!({"path": "s.png"}));
    let healthy = calls("c2", "view_image", serde_json::json!({"path": "ok.png"}));
    let (url, got) = server_on(vec![Some(view), Some(refused), Some(healthy), Some(answer("ok"))], true);
    let stop = AtomicBool::new(false);
    let live = Live::default();
    let mut login = super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", Vec::new(), false, &url, &dir, &store, "auto", &stop, &live, &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 4);
    let first = raw_input(&got[1]);
    let projected = raw_input(&got[2]);
    assert!(first[3].contains("input_image") && projected[3].contains("OpenAI rejected this image."));
    assert_eq!(first[..3], projected[..3]);
    assert_eq!(raw_input(&got[3])[..projected.len()], projected);
    let healthy = raw_input(&got[3]);
    assert!(healthy[5].contains("input_image"));
    let saved = texts(&r.items);
    assert_eq!(saved[2], first[3]);
    assert_eq!(saved, kept(&store));
    drop(store);
    db.close().unwrap();

    let store = Session::new(stoolap::Database::open(&dsn).unwrap()).unwrap();
    let mut reopened = Vec::new();
    store.items_of("s1", &mut reopened).unwrap();
    assert_eq!(texts(&reopened), saved);
    let full = sse(&[serde_json::json!({"type": "response.failed", "response": {"error": {"code": "context_length_exceeded"}}})]);
    let (url, again) = server_on(vec![Some(answer("ok")), Some(answer("side")), Some(full), Some(summed(&[], "summary")), Some(answer("ok"))], true);
    let r = turn_with_login("s1", reopened, false, &url, &dir, &store, "auto", &stop, &live, &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert_eq!(kept(&store)[..saved.len()], saved);
    aside(&url, &mut login, &store, "ann", "btw", "gpt-test", None, "Work.", &r.items, &specs(&[], true, false), "s1", &|| false, Duration::from_secs(1))
        .unwrap();
    let r = turn_with_login("s1", r.items, true, &url, &dir, &store, "auto", &stop, &live, &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let again = again.lock().unwrap();
    assert_eq!(again.len(), 5);
    for req in &again[..4] {
        assert_eq!(raw_input(req)[..healthy.len()], healthy);
        assert_eq!(req["prompt_cache_key"], got[2]["prompt_cache_key"]);
    }
    assert!(raw_input(&again[3]).last().unwrap().contains(SUMMARIZE.lines().next().unwrap()));
}

fn image_pair(id: &str) -> [Box<RawValue>; 2] {
    [
        item(&serde_json::json!({"type": "function_call", "call_id": id, "name": "view_image", "arguments": "{}"})),
        item(
            &serde_json::json!({"type": "function_call_output", "call_id": id, "output": [{"type": "input_image", "image_url": "data:image/png;base64,AAAA"}]}),
        ),
    ]
}

#[test]
fn a_refused_comparison_keeps_its_summary_and_paths_in_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let mut items = Vec::from(image_pair("comparison"));
    items[0] = item(&serde_json::json!({"type":"function_call","call_id":"comparison","name":"compare_shots","arguments":"{}"}));
    let summary = "Changed pixels: 1.\nBefore preview: /tmp/b.png\nAfter preview: /tmp/a.png";
    items[1] = item(&serde_json::json!({"type":"function_call_output","call_id":"comparison","output":[
        {"type":"input_text","text":summary},
        {"type":"input_image","image_url":"data:image/png;base64,AAAA"},
        {"type":"input_image","image_url":"data:image/png;base64,AAAB"}
    ]}));
    let saved = texts(&items);
    store.items_add("s1", &items).unwrap();
    let (url, got) = server_on(vec![Some(refusal(r#"{"error":{"code":"image_parse_error"}}"#)), Some(answer("ok"))], true);
    let mut login = super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", items, false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    assert_eq!(output(&got[1], "comparison"), format!("Images withheld.\n{summary}"));
    assert_eq!(kept(&store)[..saved.len()], saved);
}

#[test]
fn a_refused_browser_image_keeps_step_text_without_repeating_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let call = item(&serde_json::json!({"type":"function_call", "call_id":"browser-shot", "name":"browser", "arguments":"{\"steps\":[{\"op\":\"shot\"}]}"}));
    let mut items = vec![call];
    store.items_add("s1", &items).unwrap();
    store.call_started("s1", "browser-shot", "browser").unwrap();
    let summary = "1. click: ~ [2] button \"Opened\"\n2. shot: 1280 × 800.";
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j4TcAAAAASUVORK5CYII=";
    let result = crate::browser::Output { text: summary.into(), is_error: false, image: Some(crate::browser::Image::Png(png.into())) };
    store.call_done("s1", "browser-shot", &result.record(), false).unwrap();
    crate::harness::openai::member::answer_open(&store, "s1", &mut items).unwrap();
    crate::harness::openai::member::answer_open(&store, "s1", &mut items).unwrap();
    assert_eq!(items.len(), 2);
    let saved = texts(&items);
    let (url, got) = server_on(vec![Some(refusal(r#"{"error":{"code":"image_parse_error"}}"#)), Some(answer("ok"))], true);
    let mut login = super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", items, false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    assert!(!r.events.iter().any(|event| matches!(event, AgentEvent::ToolUse { .. })));
    let got = got.lock().unwrap();
    let first = got[0]["input"].as_array().unwrap().iter().find(|i| i["type"] == "function_call_output" && i["call_id"] == "browser-shot").unwrap();
    assert_eq!(
        first["output"],
        serde_json::json!([
            {"type":"input_text", "text":summary}, {"type":"input_image", "image_url":format!("data:image/png;base64,{png}"), "detail":"high"}
        ])
    );
    assert_eq!(output(&got[1], "browser-shot"), format!("Images withheld.\n{summary}"));
    assert_eq!(kept(&store)[..saved.len()], saved);
}

#[test]
fn an_unlocated_refusal_withholds_only_unaccepted_images() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let [call1, accepted] = image_pair("accepted");
    let [call2, uncertain1] = image_pair("uncertain1");
    let [call3, uncertain2] = image_pair("uncertain2");
    let seen = item(&serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "seen"}]}));
    let items = vec![call1, accepted, seen, call2, call3, uncertain1, uncertain2];
    let saved = texts(&items);
    store.items_add("s1", &items).unwrap();
    let (url, got) = server_on(vec![Some(refusal(r#"{"error":{"code":"image_parse_error"}}"#)), Some(answer("ok"))], true);
    let stop = AtomicBool::new(false);
    let mut login = super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", items, false, &url, dir.path(), &store, "auto", &stop, &Live::default(), &mut login, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    let (first, retry) = (raw_input(&got[0]), raw_input(&got[1]));
    assert_eq!(first[..6], retry[..6]);
    for id in ["uncertain1", "uncertain2"] {
        assert_eq!(output(&got[1], id), "view_image withheld: OpenAI rejected an image in this request. Read this image again alone.");
    }
    assert_eq!(kept(&store)[..saved.len()], saved);
}

#[test]
fn an_unrelated_billed_400_does_not_replace_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let items = Vec::from(image_pair("c1"));
    store.items_add("s1", &items).unwrap();
    let (url, got) =
        server(vec![Some(refusal(r#"{"error":{"code":"unknown_image_option","message":"The image data you provided does not represent a valid image."}}"#))]);
    let mut login = super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap();
    let r = turn_with_login("s1", items, false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut login, |_| {});
    assert!(end(&r.events).1.contains("(request, HTTP 400, unrecognized code)"));
    assert_eq!(got.lock().unwrap().len(), 1);
    assert!(store.rejected_images("s1").unwrap().is_none());
}

#[test]
fn a_plan_refusal_projects_only_its_indexed_image() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let [call1, first] = image_pair("c1");
    let [call2, second] = image_pair("c2");
    let items = vec![call1, call2, first, second];
    store.items_add("s1", &items).unwrap();
    let bad = refusal(r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"input[4].output[0].image_url"}}"#);
    let (url, got) = server_on(vec![Some(bad), Some(answer("ok"))], true);
    let r = turn_on(items, false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    let (first, retry) = (raw_input(&got[0]), raw_input(&got[1]));
    assert_eq!(first[..4], retry[..4], "the other image is sent unchanged");
    assert_eq!(output(&got[1], "c2"), "view_image refused: OpenAI rejected this image. Read a different image.");
}

/// The probe's answer came, but its projection is not kept: the turn
/// drops the answer, so the screen drops it too and runs none of it.
#[test]
fn an_answer_whose_projection_is_not_kept_leaves_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let items = Vec::from(image_pair("c1"));
    store.items_add("s1", &items).unwrap();
    let bad = refusal(r#"{"error":{"code":"subscription_sharing_unsupported_capability"}}"#);
    let (url, got) = server_on(vec![Some(bad), Some(calls("c2", "shell", serde_json::json!({"command": "true"})))], true);
    // the second request, the probe's, goes when the table is gone
    let mut sent = 0;
    let r = turn_on(items, false, &url, dir.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), |e| {
        if matches!(e, AgentEvent::RequestState(RequestState::Response)) {
            sent += 1;
            if sent == 2 {
                store.exec("DROP TABLE openai_rejected_images").unwrap();
            }
        }
    });
    let (is_error, error) = end(&r.events);
    assert!(is_error && error.starts_with("collab cannot keep the rejected image: "), "{error}");
    assert_eq!(got.lock().unwrap().len(), 2);
    assert!(!r.events.iter().any(|e| matches!(e, AgentEvent::ApiAttempt(ApiAttempt::Commit))));
    attempts_close(&r.events);
    assert!(r.ran.is_empty(), "{:?}", r.ran);
    assert_eq!(texts(&r.items), kept(&store));
}

#[test]
fn an_unconfirmed_plan_capability_refusal_does_not_mark_images() {
    let dir = tempfile::tempdir().unwrap();
    let store = db();
    let items = Vec::from(image_pair("c1"));
    store.items_add("s1", &items).unwrap();
    let bad = refusal(r#"{"error":{"code":"subscription_sharing_unsupported_capability"}}"#);
    let (url, got) = server_on(vec![Some(bad.clone()), Some(bad), Some(answer("ok"))], true);
    let stop = AtomicBool::new(false);
    let live = Live::default();
    let r = turn_on(items, false, &url, dir.path(), &store, "auto", &stop, &live, |_| {});
    assert!(store.rejected_images("s1").unwrap().is_none());
    let (failed, why) = end(&r.events);
    assert!(failed && why.starts_with("This request uses a feature that ChatGPT plan requests in Collab do not support. "), "{why}");
    let r = turn_on(r.items, false, &url, dir.path(), &store, "auto", &stop, &live, |_| {});
    assert_eq!(end(&r.events), (false, ""));
    let got = got.lock().unwrap();
    let (first, retry, later) = (raw_input(&got[0]), raw_input(&got[1]), raw_input(&got[2]));
    assert!(first[2].contains("input_image") && !retry[2].contains("input_image"));
    assert_eq!(first[2], later[2]);
}
