use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::time::Instant;

/// A server for one request: reads it whole, hands it to `answer`.
fn serve(answer: impl FnOnce(TcpStream, String) + Send + 'static) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let (mut len, mut head) = (0, String::new());
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        head.push_str(&String::from_utf8(body).unwrap());
        answer(s, head);
    });
    format!("http://{addr}/v1/responses")
}

/// `sse` sent chunked, `size` bytes a chunk, so lines and events break
/// across chunks.
fn chunked(mut s: TcpStream, sse: &str, size: usize) {
    s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
    for c in sse.as_bytes().chunks(size) {
        write!(s, "{:x};ext=1\r\n", c.len()).unwrap();
        s.write_all(c).unwrap();
        s.write_all(b"\r\n").unwrap();
    }
    s.write_all(b"0\r\n\r\n").unwrap();
}

const SSE: &str = concat!(
    "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"output\":[]}}\n\n",
    ": a comment\r\n",
    "data: {\"type\":\"response.reasoning_summary_part.added\",\"item_id\":\"rs_1\",\"output_index\":0,\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
    "event: response.reasoning_summary_text.delta\r\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking\"}\r\n\r\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"h\\u00e9\\n\"}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ğü\"}\n\n",
    "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"ls\\\"}\",\"call_id\":\"c1\"}}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":12,\"input_tokens_details\":{\"cached_tokens\":8},\"output_tokens\":3,\"output_tokens_details\":{\"reasoning_tokens\":1},\"total_tokens\":15}}}\n\n",
);

fn collect(url: &str, stop: &AtomicBool, idle: Duration) -> (Result<Usage, Error>, Vec<String>) {
    let mut got = Vec::new();
    let r = stream(Route::Plan, url, &[("Authorization", "Bearer t")], br#"{"model":"m","stream":true}"#, stop, idle, |e| {
        got.push(match e {
            Event::Text(t) => format!("text {t}"),
            Event::Summary(t) => format!("summary {t}"),
            Event::SummaryPart => "part".into(),
            Event::CallStart { item, call, name } => format!("call {item} {call} {name}"),
            Event::CallDelta { item, delta } => format!("args {item} {delta}"),
            Event::Item(i, _) => format!("item {}", i.get()),
            Event::Limits(l) => format!("limits {l:?}"),
            Event::Status(_)
            | Event::Code(_)
            | Event::ApiLimits(_)
            | Event::ApiFailure(_)
            | Event::ApiAttempt(_)
            | Event::RequestState(_)
            | Event::Resending(_)
            | Event::Retrying(_)
            | Event::RemoteTool
            | Event::Effort(_) => return,
        })
    });
    (r, got)
}

#[test]
fn web_search_time_matches_the_item_and_does_not_cross_streams() {
    let added = r#"data: {"type":"response.output_item.added","item":{"id":"a","type":"web_search_call","status":"in_progress"}}"#;
    let start = r#"data: {"type":"response.web_search_call.in_progress","item_id":"b","output_index":1,"sequence_number":2}"#;
    let done_a = r#"data: {"type":"response.output_item.done","item":{"id":"a","type":"web_search_call","status":"completed"}}"#;
    let done_b = r#"data: {"type":"response.output_item.done","item":{"id":"b","type":"web_search_call","status":"completed"}}"#;
    let done = r#"data: {"type":"response.completed","response":{}}"#;
    let call = |data: String| {
        let url = serve(move |s, _| chunked(s, &data, 31));
        let mut items = Vec::new();
        let end = stream(Route::Api, &url, &[], b"{}", &AtomicBool::new(false), Duration::from_secs(3), |e| {
            if let Event::Item(raw, timing) = e {
                items.push((raw.get().to_owned(), timing));
            }
        });
        (end, items)
    };
    let (end, cut) = call(format!("{added}\n\n"));
    assert!(end.is_err() && cut.is_empty(), "no finished item on disconnect");
    let (end, items) = call(format!("{start}\n\n{done_b}\n\n{done_a}\n\n{done}\n\n"));
    assert!(end.is_ok());
    assert!(items[0].0.contains(r#""id":"b""#) && items[0].1.is_some());
    assert!(items[1].0.contains(r#""id":"a""#) && items[1].1.is_none(), "start belonged to the cut stream");
    let (end, items) = call(format!("{added}\n\n{start}\n\n{done_b}\n\n{done_a}\n\n{done}\n\n"));
    assert!(end.is_ok());
    let (began_b, ended_b) = items[0].1.unwrap();
    let (began_a, ended_a) = items[1].1.unwrap();
    assert!(began_a <= began_b && began_b <= ended_b && ended_b <= ended_a);
}

#[test]
fn api_errors_are_typed_without_forwarding_service_error_text() {
    let refused = r#"{"error":{"code":"invalid_encrypted_content","message":"never show this"}}"#;
    let url = serve(move |mut s, _| {
        write!(s, "HTTP/1.1 400 No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len()).unwrap();
    });
    let stop = AtomicBool::new(false);
    let call = |url: &str| {
        let mut failures = Vec::new();
        let r = stream(Route::Api, url, &[], b"{}", &stop, Duration::from_secs(3), |e| match e {
            Event::Status(_) => {}
            Event::ApiFailure(f) => failures.push(*f),
            e => panic!("{e:?}"),
        });
        (r, failures)
    };
    assert!(matches!(call(&url).0, Err(Error::EncryptedReasoning)));

    // a code that is not plain is not kept; a plain one is
    let url = serve(move |s, _| {
        chunked(s, "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"secret part\",\"message\":\"secret-part\"}}}\n\n", 128);
    });
    let (r, failures) = call(&url);
    assert!(matches!(r, Err(Error::Failed(message)) if message == "The OpenAI API did not complete the response"));
    assert_eq!((failures[0].event, failures[0].code.as_deref(), failures[0].note().as_str()), ("response.failed", None, "."));
    // an error event, its code null in an error object or at its top
    for (event, code) in [
        (r#"{"type":"error","error":{"type":"server_error","code":null,"message":"m"}}"#, None),
        (r#"{"type":"error","code":"server_error","message":"m","param":null}"#, Some("server_error")),
    ] {
        let url = serve(move |s, _| chunked(s, &format!("data: {event}\n\n"), 128));
        let (r, failures) = call(&url);
        assert!(matches!(r, Err(Error::Failed(message)) if message == "The OpenAI API did not complete the response"), "{event}");
        assert_eq!(failures[0].code.as_deref(), code, "{event}");
    }

    // only a 400's code changes the error: a 503's stays a status, and
    // turn::send tries it again
    for (status, full) in [(400, true), (503, false)] {
        let refused = r#"{"error":{"code":"context_length_exceeded","message":"m"}}"#;
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 {status} No\r\ncontent-length: {}\r\n\r\n{refused}", refused.len()).unwrap());
        let (r, failures) = call(&url);
        assert_eq!(matches!(r, Err(Error::Full)), full, "{status}");
        assert_eq!(matches!(r, Err(Error::Status(503, _))), !full, "{status}");
        assert_eq!((failures[0].status, failures[0].code.as_deref()), (status, Some("context_length_exceeded")));
    }
}

#[test]
fn api_refusals_classify_sanitized_events_and_http_headers() {
    use ApiRefusal::{Other, Quota, RateLimit};
    // openai-python/src/openai/types/responses/{response_failed_event,
    // response_incomplete_event,response_error_event,response}.py
    let rate = r#"{"type":"error","sequence_number":1,"code":"rate_limit_exceeded","message":"Private service text","param":null}"#;
    let failed = r#"{"type":"response.failed","sequence_number":1,"response":{"error":{"code":"rate_limit_exceeded","message":"Private service text"}}}"#;
    let incomplete = r#"{"type":"response.incomplete","sequence_number":1,"response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#;
    let nested = r#"{"type":"error","error":{"code":"rate_limit_exceeded","type":"tokens"}}"#;
    let seconds = |n| Some(Duration::from_secs(n));
    for (status, json, headers, expected, suffix) in [
        (200, rate, "", RateLimit(None), " (rate_limit_exceeded)."),
        (200, failed, "retry-after: 60\r\n", RateLimit(seconds(60)), " (rate_limit_exceeded)."),
        (200, incomplete, "", Other, " (max_output_tokens)."),
        (200, nested, "x-ratelimit-reset-tokens: 59s\r\nx-ratelimit-reset-requests: 2m\r\n", RateLimit(seconds(59)), " (rate_limit_exceeded)."),
        (429, r#"{"error":{"code":"insufficient_quota","message":"Private service text"}}"#, "retry-after: 60\r\n", Quota, " (insufficient_quota)."),
        (429, r#"{"error":{"code":"rate_limit_exceeded"}}"#, "retry-after: 60\r\n", RateLimit(seconds(60)), " (rate_limit_exceeded)."),
        (429, "{}", "retry-after: -3\r\nx-ratelimit-reset-tokens: not-a-duration\r\n", RateLimit(None), "."),
        (429, r#"{"error":{"code":"echoed-prompt"}}"#, "", Other, "."),
        (429, r#"{"error":{"code":"echoed prompt"}}"#, "", Other, "."),
    ] {
        let url = serve(move |mut s, _| {
            let body = if status == 200 { format!("data: {json}\n\n") } else { json.into() };
            write!(s, "HTTP/1.1 {status} Test\r\n{headers}content-length: {}\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut failure = None;
        let error = stream(Route::Api, &url, &[], br#"{"input":"echoed-prompt"}"#, &AtomicBool::new(false), Duration::from_secs(3), |e| {
            if let Event::ApiFailure(mut f) = e {
                f.drop_echoes("sk-test", br#"{"input":"echoed-prompt"}"#);
                failure = Some(f);
            }
        })
        .unwrap_err();
        let failure = failure.unwrap();
        assert_eq!(failure.refusal(), expected, "{json}");
        assert_eq!(failure.note(), suffix);
        assert!(!error.to_string().contains("Private service text"));
    }
}

#[test]
fn retry_after_accepts_seconds_and_http_date() {
    assert_eq!(retry_after("0"), Some(Duration::ZERO));
    assert_eq!(retry_after("65"), Some(Duration::from_secs(65)));
    let future = (chrono::Utc::now() + chrono::TimeDelta::seconds(60)).format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    assert!(matches!(retry_after(&future), Some(d) if d <= Duration::from_secs(60) && d > Duration::from_secs(55)));
    for value in ["", "-1", "1.5", "6s", "18446744073709551616", "Sun, 06 Nov 1994 08:49:37 GMT"] {
        assert_eq!(retry_after(value), None, "{value}");
    }
}

#[test]
fn a_failure_keeps_only_short_plain_text() {
    let error = |code: &str, kind: &str| Some(Failure { code: code.into(), kind: kind.into(), message: "m".into(), param: None });
    // each text dropped is named; the message only by its length
    let failure = ApiFailure::new("error", error(&"a".repeat(65), "the prompt"), Some("ğ".into()), 5);
    assert_eq!((failure.code, failure.kind, failure.reason), (None, None, None));
    assert_eq!((failure.dropped, failure.message_bytes), (vec!["code", "type", "reason"], 5));
    let mut failure = ApiFailure::new("eof", None, None, 0);
    failure.request_id = failure.plain("request_id", "req id");
    assert_eq!((failure.request_id, failure.dropped), (None, vec!["request_id"]));
    let mut failure = ApiFailure::new("error", error(&"a".repeat(64), "sk-key-part"), Some("max_output_tokens".into()), 1);
    assert_eq!((failure.code.as_deref(), failure.dropped.as_slice()), (Some(&*"a".repeat(64)), ["type"].as_slice()));
    failure.drop_echoes("sk-key-part-and-more", b"");
    assert_eq!((failure.kind.as_deref(), failure.reason.as_deref()), (None, Some("max_output_tokens")));
    // a text the request holds goes, unless the API names it
    let request = format!(r#"{{"input":"{}","max_output_tokens":9}}"#, "a".repeat(64));
    failure.drop_echoes("", request.as_bytes());
    assert_eq!((failure.code, failure.reason.as_deref()), (None, Some("max_output_tokens")));
    assert_eq!(failure.dropped, ["type", "code"]);
}

#[test]
fn policy_diagnostics_exempt_only_the_named_fields_and_not_the_key() {
    let request = br#"{"input":"cyber_policy invalid_request"}"#;
    let failure = |code: &str, kind: &str| {
        let error = Failure { code: code.into(), kind: kind.into(), message: String::new(), param: None };
        ApiFailure::new("error", Some(error), Some("cyber_policy".into()), 0)
    };
    let mut f = failure("cyber_policy", "cyber_policy");
    f.drop_echoes("sk-test", request);
    assert_eq!(f.refusal(), ApiRefusal::CyberPolicy);
    assert_eq!(f.dropped, ["type", "reason"]);

    let mut f = failure("invalid_request", "invalid_request");
    f.drop_echoes("sk-test", request);
    assert_eq!(f.refusal(), ApiRefusal::Other);
    assert_eq!(f.kind.as_deref(), Some("invalid_request"));
    assert_eq!(f.dropped, ["code", "reason"]);

    let mut f = failure("cyber_policy", "invalid_request");
    f.drop_echoes("cyber", request);
    assert_eq!(f.refusal(), ApiRefusal::Other);
    assert_eq!(f.dropped, ["code", "reason"]);
}

#[test]
fn known_plan_refusals_are_exempt_in_the_code_field_only() {
    for (code, known) in [
        ("subscription_sharing_usage_limit_exceeded", true),
        ("subscription_sharing_usage_unavailable", true),
        ("subscription_sharing_user_unavailable", true),
        ("subscription_sharing_user_not_eligible", true),
        ("subscription_sharing_unsupported_capability", true),
        ("subscription_sharing_route_not_supported", true),
        ("subscription_sharing_invalid_user", true),
        ("chatpass_v2_scope_not_authorized", true),
        ("chatpass_v2_invalid_authorization_context", true),
        ("subscription_sharing_unrecognized", false),
    ] {
        let failure = || {
            let error = Failure { code: code.into(), kind: code.into(), message: String::new(), param: None };
            ApiFailure::new("error", Some(error), Some(code.into()), 0)
        };
        let mut f = failure();
        f.drop_echoes("sk-test", code.as_bytes());
        assert_eq!(f.code.as_deref(), known.then_some(code));
        assert_eq!((f.kind, f.reason), (None, None));
        let mut f = failure();
        f.drop_echoes(code, b"");
        assert!(f.code.is_none());
    }
}

#[test]
fn only_a_transient_stream_code_or_a_cut_is_retried() {
    let failure = |event, status, code: &str| {
        let error = Failure { code: code.into(), kind: "a_type".into(), message: "m".into(), param: None };
        let mut f = ApiFailure::new(event, Some(error), None, 1);
        f.status = status;
        // a request that holds the code keeps it only when the API names it
        f.drop_echoes("sk-test", format!(r#"{{"input":"{code}"}}"#).as_bytes());
        f
    };
    // (event, status, code): retried, and the line the person reads
    let table = [
        ("error", 200, "server_error", true, "OpenAI reported a server error (error, server_error, type a_type)."),
        ("response.failed", 200, "server_is_overloaded", true, "OpenAI has insufficient capacity (response.failed, server_is_overloaded, type a_type)."),
        ("error", 200, "policy_capacity_unavailable", true, "OpenAI has insufficient capacity (error, policy_capacity_unavailable, type a_type)."),
        ("http", 500, "server_error", false, "OpenAI reported a server error (http, server_error, type a_type)."),
        ("error", 200, "rate_limit_exceeded", false, "OpenAI reached a rate limit (error, rate_limit_exceeded, type a_type)."),
        ("error", 200, "an_unknown_code", false, "OpenAI did not complete the response (error, a_type)."),
        ("eof", 200, "an_unknown_code", true, "The connection closed before the response completed (eof, a_type)."),
    ];
    for (event, status, code, retried, line) in table {
        let f = failure(event, status, code);
        assert_eq!((f.transient_stream(), f.stream_note().as_str()), (retried, line), "{event} {code}");
    }
}

/// The error branch's search of the request: a 120 KB one, four texts.
/// `cargo test --release --lib echo_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn echo_cost() {
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let request = format!(r#"{{"input":"{}"}}"#, "plain words of a long conversation ".repeat(120 << 10 >> 5));
    let error = Failure { code: "rate_limit_exceeded".into(), kind: "an_unknown_type".into(), message: "m".into(), param: None };
    let mut failure = ApiFailure::new("http", Some(error), Some("an_unknown_reason".into()), 1);
    failure.request_id = Some("req_6b8f0c2a9e4d4f1b".into());
    let (a, b) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        let mut f = ApiFailure {
            code: failure.code.clone(),
            kind: failure.kind.clone(),
            reason: failure.reason.clone(),
            request_id: failure.request_id.clone(),
            ..ApiFailure::default()
        };
        f.drop_echoes("sk-test-key", std::hint::black_box(request.as_bytes()));
        std::hint::black_box(f);
    }
    let (elapsed, a, b) = (start.elapsed(), crate::ALLOCS.load(Ordering::Relaxed) - a, crate::ALLOC_BYTES.load(Ordering::Relaxed) - b);
    println!("{} bytes searched for 4 texts in {n} passes: {elapsed:?}, {a} allocations, {b} B", request.len());
}

#[test]
fn a_stream_tells_its_text_items_and_usage() {
    for size in [1, 7, 4096] {
        let (tx, rx) = std::sync::mpsc::channel();
        let url = serve(move |s, req| {
            tx.send(req).unwrap();
            chunked(s, SSE, size)
        });
        let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
        assert_eq!(r.unwrap(), Usage { input: 12, output: 3, cached: 8, reasoning: 1, tier: None }, "chunks of {size}");
        assert_eq!(
            got,
            [
                "part",
                "summary thinking",
                "text hé\n",
                "text ğü",
                r#"item {"type":"function_call","name":"shell","arguments":"{\"command\":\"ls\"}","call_id":"c1"}"#
            ]
        );
        let req = rx.recv().unwrap();
        assert!(req.starts_with("POST /v1/responses HTTP/1.1\r\n"), "{req}");
        assert!(req.contains("\r\nAuthorization: Bearer t\r\n") && req.ends_with(r#"{"model":"m","stream":true}"#), "{req}");
    }
}

#[test]
fn a_stream_with_a_length_or_none_is_read_too() {
    let url = serve(|mut s, _| write!(s, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
    assert!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0.is_ok());
    let url = serve(|mut s, _| write!(s, "HTTP/1.1 200 OK\r\n\r\n{SSE}").unwrap());
    assert!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0.is_ok());
}

/// The plan's usage in an answer's head is told after its status, each
/// window as the Codex member names it; a head without it, or a window
/// that says only 0, tells none.
#[test]
fn an_answer_s_usage_headers_are_its_limits() {
    let usage = "x-codex-primary-used-percent: 12.5\r\nX-Codex-Primary-Window-Minutes: 300\r\nx-codex-primary-reset-at: 1796750000\r\n\
                     x-codex-secondary-used-percent: 100\r\nx-codex-secondary-window-minutes: 10080\r\n";
    let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\n{usage}content-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
    let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
    assert!(r.is_ok());
    let five = Limit { name: "openai_five_hour".into(), used: 0.125, resets: 1_796_750_000, status: "allowed".into() };
    let week = Limit { name: "openai_seven_day".into(), used: 1.0, resets: 0, status: "rejected".into() };
    assert_eq!(got[0], format!("limits {:?}", [five, week]));
    let zero = "x-codex-primary-used-percent: 0\r\nx-codex-secondary-used-percent: many\r\n";
    let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\n{zero}content-length: {}\r\n\r\n{SSE}", SSE.len()).unwrap());
    assert!(!collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).1.iter().any(|e| e.starts_with("limits")));
    let url = serve(|mut s, _| write!(s, "HTTP/1.1 503 Busy\r\nx-codex-primary-used-percent: 50\r\ncontent-length: 2\r\n\r\n{{}}").unwrap());
    let (r, got) = collect(&url, &AtomicBool::new(false), Duration::from_secs(10));
    assert!(matches!(r, Err(Error::Status(503, _))) && got.is_empty(), "{got:?}");
}

#[test]
fn a_refusal_says_what_the_errors_page_says_of_its_code() {
    let error = |code: &str, param: &str| serde_json::json!({"error": {"code": code, "message": "m", "param": param}}).to_string();
    for (status, body, said) in [
        (
            429,
            error("subscription_sharing_usage_limit_exceeded", ""),
            "used up (subscription_sharing_usage_limit_exceeded). Manage ChatGPT usage: https://chatgpt.com/settings/usage",
        ),
        (503, error("subscription_sharing_usage_unavailable", ""), "not available now"),
        (503, error("subscription_sharing_user_unavailable", ""), "not available now (subscription_sharing_user_unavailable)"),
        (403, error("chatpass_v2_invalid_authorization_context", ""), "grant does not allow this request (chatpass_v2_invalid_authorization_context)"),
        (400, error("subscription_sharing_unsupported_capability", "tools[2]"), "does not support tools[2]"),
        (403, error("subscription_sharing_route_not_supported", ""), "route"),
        (403, error("subscription_sharing_user_not_eligible", ""), "cannot use its plan"),
        (403, error("chatpass_v2_scope_not_authorized", ""), "grant"),
        (401, error("subscription_sharing_invalid_user", ""), "refused the login"),
        (403, r#"{"detail":"not in this region"}"#.into(), "denied access to the ChatGPT plan"),
        (400, error("unmapped", ""), "rejected the ChatGPT plan request (unmapped)"),
    ] {
        let url = serve(move |mut s, _| write!(s, "HTTP/1.1 {status} No\r\nx-request-id: req-1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap());
        match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
            Err(Error::Status(s, why)) => assert!(s == status && why.contains(said) && !why.contains("req-1"), "{status}: {why}"),
            other => panic!("{other:?}"),
        }
    }
    // the limit in the stream, after it started
    let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"m\"}}}\n\n";
    let url = serve(move |s, _| chunked(s, failed, 64));
    assert!(
        matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Failed(why)) if why.contains(crate::harness::openai::USAGE_LIMIT))
    );
}

/// The two lists of plan codes stay the same: a code named in a detail
/// has its own text, and no code of the billed API has one.
#[test]
fn every_known_plan_code_has_its_notice() {
    for code in [
        crate::harness::openai::USAGE_LIMIT,
        crate::harness::openai::USAGE_UNAVAILABLE,
        "subscription_sharing_user_unavailable",
        "subscription_sharing_user_not_eligible",
        "subscription_sharing_unsupported_capability",
        "subscription_sharing_route_not_supported",
        "subscription_sharing_invalid_user",
        "chatpass_v2_scope_not_authorized",
        "chatpass_v2_invalid_authorization_context",
    ] {
        assert_eq!(plan_refusal(code), Some(code));
        assert!(meaning(code, None).is_some() && plan_notice(code).is_some(), "{code}");
    }
    for code in ["insufficient_quota", "rate_limit_exceeded", "fixture_unknown"] {
        assert!(plan_refusal(code).is_none() && plan_notice(code).is_none(), "{code}");
    }
}

#[test]
fn a_400_for_an_image_names_it_the_input_or_no_part() {
    let unsupported = |param| meaning("subscription_sharing_unsupported_capability", param).unwrap();
    assert!(unspecified_capability(&unsupported(None)));
    for param in ["tools[2]", "input[0].encrypted_content", "input[3].output[0].image_url"] {
        assert!(!unspecified_capability(&unsupported(Some(param))));
    }
    let mut error = Failure { code: UNSUPPORTED_CODE.to_owned(), param: Some("input[3].output[0].image_url".to_owned()), ..Failure::default() };
    assert!(matches!(image_capability(&error), Some(Error::ImageCapability(3))));
    error.param = Some("input[3].encrypted_content".to_owned());
    assert!(image_capability(&error).is_none());
}

#[test]
fn an_error_status_comes_back_without_its_body() {
    let url = serve(|mut s, _| s.write_all(b"HTTP/1.1 429 Too Many Requests\r\ncontent-length: 14\r\n\r\n{\"error\":\"rl\"}").unwrap());
    match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
        Err(Error::Status(429, why)) => assert_eq!(why, "OpenAI blocked the ChatGPT plan request"),
        other => panic!("{other:?}"),
    }
    // a request longer than the window, refused at once or in the stream
    let body = r#"{"error":{"code":"context_length_exceeded"}}"#;
    let url = serve(move |mut s, _| write!(s, "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap());
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Full)));
    let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"m\"}}}\n\n";
    let url = serve(move |s, _| chunked(s, failed, 5));
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Full)));
}

#[test]
fn a_failed_or_broken_stream_is_an_error() {
    let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"x\",\"message\":\"overloaded\"}}}\n\n";
    let url = serve(move |s, _| chunked(s, failed, 5));
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Failed(m)) if !m.contains("overloaded")));
    // the connection closes before response.completed
    let cut = &SSE[..SSE.len() - 20];
    let url = serve(move |mut s, _| write!(s, "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{cut}", cut.len() + 100).unwrap());
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
    let url = serve(|s, _| chunked(s, "data: {not json\n\n", 4));
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
    let url = serve(|s, _| chunked(s, "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n", 4));
    assert!(matches!(collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0, Err(Error::Bad(_))));
}

#[test]
fn stop_and_silence_end_a_stream_at_once() {
    let hang = |mut s: TcpStream, _| {
        s.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    };
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        s2.store(true, Ordering::Relaxed);
    });
    let start = Instant::now();
    assert!(matches!(collect(&serve(hang), &stop, Duration::from_secs(60)).0, Err(Error::Stopped)));
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    let start = Instant::now();
    assert!(matches!(collect(&serve(hang), &AtomicBool::new(false), Duration::from_millis(400)).0, Err(Error::Idle)));
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
}

#[test]
fn stopped_before_it_is_sent_nothing_is_sent() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
    assert!(matches!(collect(&url, &AtomicBool::new(true), Duration::from_secs(10)).0, Err(Error::Stopped)));
    l.set_nonblocking(true).unwrap();
    assert_eq!(l.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "a connection was made");
}

#[test]
fn an_event_after_stop_is_not_told_though_it_is_read_in() {
    let two = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"b\"}\n\n";
    // both events in one chunk, so in one buffer
    let url = serve(move |s, _| chunked(s, two, 4096));
    let stop = AtomicBool::new(false);
    let mut got = Vec::new();
    let r = stream(Route::Plan, &url, &[], b"{}", &stop, Duration::from_secs(10), |e| {
        if let Event::Text(t) = e {
            got.push(t.to_owned());
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
    assert_eq!(got, ["a"]);
}

#[test]
fn an_event_of_many_lines_is_read_up_to_its_limit() {
    let sse = "data: {\"type\":\ndata: \"response.output_text.delta\",\ndata: \"delta\":\"x\"}\n\ndata: {\"type\":\"response.completed\"}\n\n";
    let run = |max| {
        let url = serve(move |s, _| chunked(s, sse, 9));
        let mut got = Vec::new();
        let r = stream_upto(Route::Plan, &url, &[], b"{}", &AtomicBool::new(false), Duration::from_secs(10), max, |e| {
            if let Event::Text(t) = e {
                got.push(t.to_owned());
            }
        });
        (r, got)
    };
    let (r, got) = run(80);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(got, ["x"]);
    assert!(matches!(run(40).0, Err(Error::Bad(m)) if m.contains("too long")));
}

#[test]
fn a_long_error_body_of_one_line_keeps_its_status() {
    let url = serve(|mut s, _| {
        let body = "e".repeat(100_000);
        write!(s, "HTTP/1.1 500 Internal Server Error\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    });
    match collect(&url, &AtomicBool::new(false), Duration::from_secs(10)).0 {
        Err(Error::Status(500, why)) => assert_eq!(why, "OpenAI rejected the ChatGPT plan request"),
        other => panic!("{other:?}"),
    }
}

/// TLS to the real service, with no account: its 401 comes back.
/// `cargo test --lib tls_reaches -- --ignored`
#[test]
#[ignore]
fn tls_reaches_the_real_service() {
    match collect("https://api.openai.com/v1/responses", &AtomicBool::new(false), Duration::from_secs(30)).0 {
        Err(Error::Status(401, why)) => assert!(!why.is_empty()),
        other => panic!("{other:?}"),
    }
}

/// What reading an answer's head costs a request: N calls to
/// a local server whose head has 20 headers, the plan's usage ones with
/// LIMITS=1, an API request's with API=1.
/// `cargo test --lib head_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn head_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let mut head = String::from("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n");
    for h in ["date", "server", "openai-version", "openai-processing-ms", "x-request-id", "x-envoy-upstream-service-time", "cf-ray", "cf-cache-status"] {
        head.push_str(&format!("{h}: 0123456789abcdef0123456789abcdef\r\n"));
    }
    for h in ["strict-transport-security", "x-content-type-options", "alt-svc", "x-codex-turn-state", "set-cookie", "vary"] {
        head.push_str(&format!("{h}: some-value; with=parts\r\n"));
    }
    if std::env::var_os("LIMITS").is_some() {
        head.push_str("x-codex-primary-used-percent: 12.5\r\nx-codex-primary-window-minutes: 300\r\nx-codex-primary-reset-at: 1796750000\r\n");
        head.push_str("x-codex-secondary-used-percent: 40\r\nx-codex-secondary-window-minutes: 10080\r\nx-codex-secondary-reset-at: 1797000000\r\n");
    }
    // API=1: an API request's, with its rate limit headers
    let route = if std::env::var_os("API").is_some() { Route::Api } else { Route::Plan };
    if route == Route::Api {
        for h in &API_KEEP[..9] {
            head.push_str(&format!("{h}: 12ms\r\n"));
        }
    }
    let done = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":3}}}\n\n";
    let answer = format!("{head}content-length: {}\r\n\r\n{done}", done.len());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/responses", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut len, mut line) = (0, String::new());
            while line != "\r\n" {
                line.clear();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            r.read_exact(&mut vec![0; len]).unwrap();
            s.write_all(answer.as_bytes()).unwrap();
        }
    });
    let stop = AtomicBool::new(false);
    let call = || stream(route, &url, &[], b"{}", &stop, Duration::from_secs(10), |_| {}).unwrap();
    call();
    let (allocs, bytes, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for _ in 0..n {
        call();
    }
    let took = start.elapsed() / n;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(n), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(n));
    println!("a request: {allocs} allocations, {bytes} bytes, {took:?}");
}

#[test]
fn a_url_is_split_or_refused() {
    assert!(matches!(collect("ftp://x/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
    assert!(matches!(collect("https://:1/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
    assert!(matches!(collect("http://x:port/", &AtomicBool::new(false), Duration::from_secs(1)).0, Err(Error::Bad(_))));
}
