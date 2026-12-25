//! What a failed turn says for each case. Each body here is synthetic, not
//! a recording. Only `usage_not_included` is a code that Codex's source
//! reads (openai/codex codex-api/src/error.rs at f8cc658).

use super::*;

/// What a turn of the plan (else of the API key) came to when the service
/// gave `reply` to every try.
struct Failed {
    said: String,
    badge: Option<u16>,
    retry: TurnRetry,
    tries: usize,
    /// The openai_requests rows, the error log's lines and collab.log's.
    kept: String,
    /// The lines the front ends get: the failure's, and those of a retry
    /// or a notice.
    told: String,
}

fn failed(plan: bool, reply: &str) -> Failed {
    let home = tempfile::tempdir().unwrap();
    super::super::super::models::HOME.set(Some(home.path().to_owned()));
    let (url, seen) = server(vec![Some(reply.to_owned()); 6]);
    let mut login: Box<dyn Login> = if plan {
        Box::new(super::super::super::auth::Token("fake-plan-token".into()))
    } else {
        Box::new(super::super::super::api_key::ApiKey::parse("sk-test".into()).unwrap())
    };
    let store = db();
    let log = home.path().join("collab.log");
    let target = crate::platform::log::Target::open(&log).unwrap();
    let scope = target.enter();
    let run = turn_with_login("s1", Vec::new(), false, &url, home.path(), &store, "auto", &AtomicBool::new(false), &Live::default(), &mut *login, |_| {});
    drop(scope);
    let Some(AgentEvent::TurnEnd { is_error: true, error, retry, .. }) = run.events.last() else { panic!("the turn did not fail") };
    let path = super::super::super::failures::path().unwrap();
    let mut kept = requests(&store).join("\n");
    kept.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
    kept.push_str(&std::fs::read_to_string(&log).unwrap());
    let said = error.replace(&path.display().to_string(), "LOG");
    let badge = run.events.iter().rev().find_map(|e| if let AgentEvent::FailStatus(s) = e { Some(*s) } else { None });
    let tries = seen.lock().unwrap().len();
    let lines = run.events.iter().filter_map(|e| match e {
        AgentEvent::TurnEnd { error, .. } => Some(error.as_str()),
        AgentEvent::RequestRetry(s) | AgentEvent::Notice(s) | AgentEvent::McpNotice(s) | AgentEvent::Text(s) | AgentEvent::Unrecorded(_, s) => Some(s),
        _ => None,
    });
    let told = lines.collect::<Vec<_>>().join("\n");
    super::super::super::models::HOME.set(None);
    Failed { said, badge, retry: *retry, tries, kept, told }
}

fn http(status: u16, body: &str) -> String {
    format!("HTTP/1.1 {status} Fixture\r\nretry-after: 0\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
}

fn event(json: &str) -> String {
    http(200, &format!("data: {json}\n\n"))
}

fn code(code: &str) -> String {
    format!(r#"{{"error":{{"code":"{code}","message":"private fixture text"}}}}"#)
}

fn ended(code: &str) -> String {
    event(&format!(r#"{{"type":"response.failed","response":{{"error":{{"code":"{code}","message":"private fixture text"}}}}}}"#))
}

const PLAN: bool = true;
const API: bool = false;

/// Each case's line, its badge and the tries it took. The badges and the
/// tries are those from before the lines had these words.
#[test]
fn each_failed_request_says_what_happened_and_what_to_do() {
    let rejected = "OpenAI rejected the request. The answer names no cause. Copy the details if you report it.";
    let busy = "OpenAI is temporarily unavailable. Wait a moment, then try again.";
    let undone = "OpenAI did not complete the response. Try again. If it repeats, copy the details for a report.";
    let long = "The response reached its output limit. Ask for a shorter answer or split the request.";
    let route = "Collab could not use this request with your ChatGPT plan. Copy the details for a report. A new sign-in or a billing change may not help.";
    let account = "ChatGPT plan use is unavailable for this account or workspace in Collab. \
                   Choose another account or workspace with access, or use an API key (billed separately).";
    let unchecked = "OpenAI could not check access to your ChatGPT plan. Wait a moment, then try again. You do not need to sign in again.";
    let usage = "You reached a ChatGPT usage limit in Collab. Check your ChatGPT usage to see your options: https://chatgpt.com/settings/usage";
    let quota = "The API project hit a billing or usage limit. Check the API project's billing and limits. Trying again will not help.";
    let limiting = "The OpenAI API is limiting requests. Collab waited and tried again, and the limit still holds. Try again later.";
    let incomplete = event(r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#);
    let of_type = r#"{"error":{"type":"invalid_request_error"}}"#;
    let part = r#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"tools[2]"}}"#;
    let cases = [
        ("turn-http-plain", PLAN, http(400, "private fixture text"), rejected, "HTTP 400", Some(400), 1),
        ("turn-http-unknown", PLAN, http(400, &code("fixture_unknown")), rejected, "HTTP 400, unrecognized code", Some(400), 1),
        ("turn-http-type", PLAN, http(400, of_type), rejected, "HTTP 400", Some(400), 1),
        (
            "turn-http-detail",
            PLAN,
            http(403, r#"{"detail":"private fixture text"}"#),
            "OpenAI denied access to the ChatGPT plan. Check what the account and workspace can use, or use an API key (billed separately).",
            "HTTP 403",
            Some(403),
            1,
        ),
        ("turn-http-401", PLAN, http(401, "{}"), "OpenAI could not verify this ChatGPT sign-in. Sign in with ChatGPT again.", "HTTP 401", Some(401), 1),
        (
            "turn-http-429",
            PLAN,
            http(429, "{}"),
            "OpenAI did not accept the request now. The answer names no cause. Check your ChatGPT usage, or try again later.",
            "HTTP 429",
            Some(429),
            1,
        ),
        ("turn-http-500", PLAN, http(500, "{}"), busy, "HTTP 500", Some(500), 1),
        (
            "turn-http-ineligible",
            PLAN,
            http(403, &code("subscription_sharing_user_not_eligible")),
            account,
            "HTTP 403, subscription_sharing_user_not_eligible",
            Some(403),
            1,
        ),
        ("turn-http-scope", PLAN, http(403, &code("chatpass_v2_scope_not_authorized")), route, "HTTP 403, chatpass_v2_scope_not_authorized", Some(403), 1),
        (
            "turn-http-invalid-user",
            PLAN,
            http(401, &code("subscription_sharing_invalid_user")),
            "OpenAI could not verify this ChatGPT sign-in. \
             Copy the details for a report. Sign in again only if Collab says that your saved sign-in no longer works.",
            "HTTP 401, subscription_sharing_invalid_user",
            Some(401),
            1,
        ),
        (
            "turn-http-capability",
            PLAN,
            http(400, part),
            "This request uses a feature that ChatGPT plan requests in Collab do not support. Trying again will not help. Copy the details for a report.",
            "HTTP 400, subscription_sharing_unsupported_capability",
            Some(400),
            1,
        ),
        (
            "turn-http-usage",
            PLAN,
            http(429, &code(super::super::super::USAGE_LIMIT)),
            usage,
            "HTTP 429, subscription_sharing_usage_limit_exceeded",
            Some(429),
            1,
        ),
        ("turn-sse-failed", PLAN, ended("fixture_unknown"), undone, "unrecognized code", None, 1),
        ("turn-sse-code-only", PLAN, event(r#"{"type":"error","code":"fixture_unknown"}"#), undone, "unrecognized code", None, 1),
        ("turn-sse-incomplete", PLAN, incomplete.clone(), long, "max_output_tokens", None, 1),
        (
            "turn-sse-usage-not-included",
            PLAN,
            ended("usage_not_included"),
            "This request is not included in your ChatGPT usage. \
             Check what the account and workspace can use, choose another model, or use an API key (billed separately).",
            "usage_not_included",
            None,
            1,
        ),
        ("turn-sse-usage", PLAN, ended(super::super::super::USAGE_LIMIT), usage, "subscription_sharing_usage_limit_exceeded", None, 1),
        ("api-turn-400", API, http(400, &code("fixture_unknown")), rejected, "HTTP 400, unrecognized code", Some(400), 1),
        (
            "api-turn-401",
            API,
            http(401, &code("invalid_api_key")),
            "OpenAI did not accept the API key. Check the key for the intended API project, or enter a new key.",
            "HTTP 401, invalid_api_key",
            Some(401),
            1,
        ),
        (
            "api-turn-403",
            API,
            http(403, "{}"),
            "This API key does not have access to this request. Check the key's permissions and project, or use another API key.",
            "HTTP 403",
            Some(403),
            1,
        ),
        ("api-turn-429-rate", API, http(429, &code("rate_limit_exceeded")), limiting, "HTTP 429, rate_limit_exceeded", None, 3),
        ("api-turn-429-quota", API, http(429, &code("insufficient_quota")), quota, "HTTP 429, insufficient_quota", Some(429), 1),
        (
            "api-turn-429-code",
            API,
            http(429, &code("fixture_unknown")),
            "OpenAI did not accept the request now. The answer names no cause. Check the API project's limits, or try again later.",
            "HTTP 429, unrecognized code",
            Some(429),
            1,
        ),
        ("api-turn-500", API, http(500, "private fixture text"), busy, "HTTP 500", Some(500), 1),
        ("api-turn-sse-quota", API, ended("insufficient_quota"), quota, "insufficient_quota", None, 1),
        ("api-turn-sse-incomplete", API, incomplete, long, "max_output_tokens", None, 1),
    ];
    // each case has its own server and home: at once, as the waits of the
    // rate limit are real
    std::thread::scope(|s| {
        for (case, plan, reply, line, detail, badge, tries) in cases {
            s.spawn(move || {
                let got = failed(plan, &reply);
                // a plan refusal before the stream writes no log
                let log = if plan && got.badge.is_some() { "" } else { ". Details: LOG" };
                assert_eq!(got.said, format!("{line} (request, {detail}){log}"), "{case}");
                assert_eq!((got.badge, got.tries), (badge, tries), "{case}");
                let hold = plan && detail.contains(super::super::super::USAGE_LIMIT);
                assert!(got.retry == if hold { TurnRetry::PlanLimit } else { TurnRetry::Never }, "{case}");
                assert!(!format!("{}{}", got.kept, got.told).contains("private fixture text"), "{case}");
            });
        }
    });
    // busy: the errors page's waits first
    for (reply, line, detail, badge) in [
        (http(503, &code("subscription_sharing_usage_unavailable")), unchecked, "HTTP 503, subscription_sharing_usage_unavailable)", Some(503)),
        (ended("server_is_overloaded"), busy, "server_is_overloaded). Details: LOG", None),
    ] {
        let got = failed(PLAN, &reply);
        assert_eq!(got.said, format!("{line} (request, {detail}"));
        assert_eq!((got.badge, got.tries), (badge, BUSY.len() + 1));
    }
}

/// A code's and a message's own words reach no front end, no log line and
/// no row, though the code has only a code's characters.
#[test]
fn the_service_s_own_words_reach_no_screen_log_or_row() {
    const SECRET: &str = "fixture_secret_9f31";
    let body = |code: &str, kind: &str| format!(r#"{{"error":{{"code":"{code}","type":"{kind}","message":"{SECRET}","param":"{SECRET}"}}}}"#);
    let replies = [
        http(400, &body("subscription_sharing_unsupported_capability", "")),
        http(400, &body(SECRET, SECRET)),
        http(400, &body("", SECRET)),
        http(400, &body(&format!("web_search_{SECRET}"), "")),
        http(400, &body(&format!("mcp__{SECRET}"), "")),
        http(429, &body(SECRET, "")),
        http(400, SECRET),
        ended(SECRET),
        event(&format!(r#"{{"type":"error","code":"{SECRET}","message":"{SECRET}"}}"#)),
        event(&format!(r#"{{"type":"response.incomplete","response":{{"incomplete_details":{{"reason":"{SECRET}"}}}}}}"#)),
    ];
    std::thread::scope(|s| {
        for reply in &replies {
            for plan in [PLAN, API] {
                s.spawn(move || {
                    let got = failed(plan, reply);
                    for (place, text) in [("line", &got.said), ("events", &got.told), ("log and rows", &got.kept)] {
                        assert!(!text.contains(SECRET), "{place}: {text}");
                    }
                    assert_eq!(got.tries, 1, "{}", got.said);
                });
            }
        }
    });
}

/// A sign-in that ends between two tries says so itself: its words name
/// the command, which the failure's sign-in button reads.
#[test]
fn a_failed_sign_in_keeps_its_own_words() {
    struct Once(bool);
    impl Login for Once {
        fn access(&mut self, _: &AtomicBool) -> Result<String, super::super::super::auth::Failure> {
            if std::mem::take(&mut self.0) { Ok("fake-plan-token".into()) } else { Err("Signed out. Run `collab login openai`.".into()) }
        }
        fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, super::super::super::auth::Failure> {
            Ok(true)
        }
    }
    let (url, _) = server(vec![Some(http(401, "{}"))]);
    let dir = tempfile::tempdir().unwrap();
    let run = turn_with_login("s1", Vec::new(), false, &url, dir.path(), &db(), "auto", &AtomicBool::new(false), &Live::default(), &mut Once(true), |_| {});
    let (failed, why) = end(&run.events);
    assert_eq!((failed, why), (true, "Signed out. Run `collab login openai`."));
    assert!(crate::runtime::member::sign_in::Provider::in_error(why).is_some());
}
