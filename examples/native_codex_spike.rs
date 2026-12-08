//! Spike for task 869 (plan #8608): codex-rs's leaf crates inside collab,
//! with no network. codex-login reads a fake ChatGPT auth.json in a temp
//! CODEX_HOME; codex-api streams one request from a local fake Responses
//! server, whose answer is a function call; codex-apply-patch applies a
//! patch in a temp dir. `cargo run --example native_codex_spike --features native-codex`

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use codex_api::{AuthProvider, Compression, Provider, ResponseEvent, ResponsesClient, RetryConfig};
use codex_login::default_client::create_client;
use codex_login::{AuthCredentialsStoreMode, AuthKeyringBackendKind, load_auth_dot_json};
use codex_protocol::models::ResponseItem;
use futures::StreamExt;
use http::{HeaderMap, HeaderValue};

/// The bearer token and account a ChatGPT login gives, as codex sends them.
struct Bearer {
    token: String,
    account: Option<String>,
}

impl AuthProvider for Bearer {
    fn add_auth_headers(&self, headers: &mut HeaderMap) -> Result<(), codex_api::AuthError> {
        headers.insert(http::header::AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {}", self.token)).unwrap());
        if let Some(a) = &self.account {
            headers.insert("chatgpt-account-id", HeaderValue::from_str(a).unwrap());
        }
        Ok(())
    }
}

fn fake_jwt() -> String {
    let header = base64_url(br#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64_url(
        br#"{"email":"user@example.com","https://api.openai.com/auth":{"chatgpt_plan_type":"pro","chatgpt_account_id":"acct-1","chatgpt_user_id":"user-1"}}"#,
    );
    format!("{header}.{payload}.sig")
}

/// base64url without padding, enough for the fake JWT.
fn base64_url(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &x)| n | (x as u32) << (16 - 8 * i));
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// Serves one request: reads it whole, checks its bearer, answers with SSE
/// whose one output item is a function call.
fn fake_responses_server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let (mut len, mut auth) = (0, String::new());
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let lower = line.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            if lower.starts_with("authorization:") {
                auth = line.trim().to_owned();
            }
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(auth.ends_with("Bearer test-access-token"), "{auth}");
        assert_eq!(req["model"], "gpt-test");
        let call = serde_json::json!({"type": "response.output_item.done", "item": {
            "type": "function_call", "name": "shell", "arguments": "{\"command\":[\"echo\",\"hi\"]}", "call_id": "call_1"}});
        let done = serde_json::json!({"type": "response.completed", "response": {"id": "resp_1",
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15}}});
        let sse = format!("event: response.output_item.done\ndata: {call}\n\nevent: response.completed\ndata: {done}\n\n");
        let mut w = s;
        write!(w, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{sse}", sse.len()).unwrap();
    });
    format!("http://{addr}/v1")
}

fn main() {
    // codex-login: a fake ChatGPT auth.json in a temp CODEX_HOME
    let home = tempfile::tempdir().unwrap();
    let auth = serde_json::json!({"OPENAI_API_KEY": null, "tokens": {"id_token": fake_jwt(),
        "access_token": "test-access-token", "refresh_token": "test-refresh-token"}, "last_refresh": "2026-12-08T00:00:00Z"});
    std::fs::write(home.path().join("auth.json"), auth.to_string()).unwrap();
    let dot = load_auth_dot_json(home.path(), AuthCredentialsStoreMode::File, AuthKeyringBackendKind::default()).unwrap().unwrap();
    let tokens = dot.tokens.unwrap();
    assert_eq!(tokens.id_token.chatgpt_account_id.as_deref(), Some("acct-1"));
    println!("login: read auth.json, account {:?}", tokens.id_token.chatgpt_account_id);

    // codex-api: one streamed request to the local fake server, on a
    // current-thread runtime as a native member's thread would run it
    let base_url = fake_responses_server();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let events = rt.block_on(async {
        let provider = Provider {
            name: "fake".into(),
            base_url,
            query_params: None,
            headers: HeaderMap::new(),
            retry: RetryConfig { max_attempts: 1, base_delay: Duration::from_millis(1), retry_429: false, retry_5xx: false, retry_transport: false },
            stream_idle_timeout: Duration::from_secs(5),
        };
        let bearer = Bearer { token: tokens.access_token.clone(), account: tokens.id_token.chatgpt_account_id.clone() };
        let client = ResponsesClient::new(codex_api::ReqwestTransport::from_http_client(create_client()), provider, Arc::new(bearer));
        let body = serde_json::json!({"model": "gpt-test", "input": [{"role": "user", "content": "say hi"}], "stream": true});
        let mut stream = client.stream(body, HeaderMap::new(), Compression::None, None).await.unwrap();
        let mut events = Vec::new();
        while let Some(e) = stream.next().await {
            events.push(e.unwrap());
        }
        events
    });
    let call = events.iter().find_map(|e| match e {
        ResponseEvent::OutputItemDone(ResponseItem::FunctionCall { name, arguments, call_id, .. }) => Some((name, arguments, call_id)),
        _ => None,
    });
    let (name, arguments, call_id) = call.expect("a function call");
    assert_eq!((name.as_str(), call_id.as_str()), ("shell", "call_1"));
    let usage = events.iter().find_map(|e| match e {
        ResponseEvent::Completed { token_usage, .. } => token_usage.as_ref().map(|u| u.total_tokens),
        _ => None,
    });
    assert_eq!(usage, Some(15));
    println!("api: function call {name}({arguments}) as {call_id}, {} tokens", usage.unwrap());

    // codex-apply-patch: a patch applied in a temp dir
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
    let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+three\n*** End Patch";
    let cwd = codex_utils_path_uri::PathUri::from_abs_path(&codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(dir.path()).unwrap());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    rt.block_on(codex_apply_patch::apply_patch(patch, &cwd, &mut out, &mut err, codex_exec_server::LOCAL_FS.as_ref(), None)).unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\nthree\n");
    println!("apply-patch: {}", String::from_utf8_lossy(&out).trim());
}
