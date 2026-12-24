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

//! An OpenAI member on the live service: a small
//! turn with one shell call, then a second turn for the prompt cache. It
//! uses the Sign in with ChatGPT login (`collab login openai`) and the
//! plan's quota on api.openai.com, so it runs only when asked:
//! `cargo nextest run --test it real_openai:: --run-ignored only`. The record here is still
//! the one from the ChatGPT backend; the next pilot run on
//! api.openai.com records it again. The
//! pilot's requests are counted over all its runs: each run needs
//! the user's OK for its requests, and a run that fails is fixed against the
//! record, not run again.
//!
//! The member's requests go through a local proxy, which sends them on to
//! the service and keeps each answer raw. The answers, with their ids and
//! encrypted parts taken out, are `tests/fixtures/openai_live`; the tests
//! that are not ignored check that the fake service in `openai.rs` sends
//! the fields the live one sends, that the parser reads the record, and
//! that the record holds no id.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use collab::harness::openai::auth::Route;
use collab::harness::openai::responses::{self, Event};
use serde_json::{Map, Value};

/// The plan's limit headers that the ChatGPT backend sent; a
/// record keeps them, to show whether api.openai.com sends them too.
const LIMITS: [&str; 7] = [
    "x-codex-primary-used-percent",
    "x-codex-primary-window-minutes",
    "x-codex-primary-reset-at",
    "x-codex-secondary-used-percent",
    "x-codex-secondary-window-minutes",
    "x-codex-secondary-reset-at",
    "x-codex-rate-limit-reached-type",
];
/// The answer's headers the record keeps: the limits, and those codex
/// reads that the member does not (codex-api sse/responses.rs). The last
/// two are ids, kept redacted.
const KEPT: [&str; 11] =
    [LIMITS[0], LIMITS[1], LIMITS[2], LIMITS[3], LIMITS[4], LIMITS[5], LIMITS[6], "openai-model", "x-reasoning-included", "x-codex-turn-state", "x-request-id"];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openai_live")
}

/// The data of each event in an SSE body, as JSON.
fn events(sse: &[u8]) -> Vec<Value> {
    sse.split(|b| *b == b'\n').filter_map(|l| l.strip_prefix(b"data: ")).filter_map(|d| serde_json::from_slice(d).ok()).collect()
}

/// An answer's head and body, split at the blank line.
fn split(answer: &[u8]) -> (&str, &[u8]) {
    let at = answer.windows(4).position(|w| w == b"\r\n\r\n").expect("no head") + 4;
    (std::str::from_utf8(&answer[..at]).unwrap(), &answer[at..])
}

/// The keys whose values say who or what: ids, the encrypted reasoning,
/// and the request's own parts that the response repeats.
const REDACT: [&str; 10] =
    ["id", "response_id", "item_id", "call_id", "encrypted_content", "prompt_cache_key", "safety_identifier", "user", "instructions", "tools"];

/// The keys whose values are credentials, in any case: a record holds none.
const CREDENTIALS: [&str; 4] = ["access_token", "refresh_token", "id_token", "authorization"];

/// Whether key `k` is REDACT's, or a credential's in any case.
fn redacts(k: &str) -> bool {
    REDACT.contains(&k) || CREDENTIALS.iter().any(|c| c.eq_ignore_ascii_case(k))
}

/// Whether `s` is an id as the service makes them: a short lowercase
/// prefix, `_`, then at least 16 letters and digits (msg_…, fc_…, resp_…).
fn is_id(s: &str) -> bool {
    s.split_once('_').is_some_and(|(p, rest)| {
        (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_lowercase()) && rest.len() >= 16 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// `v` with the values of REDACT's and CREDENTIALS' keys, every id and
/// bearer token in a value, and every key that is an id redacted; an id
/// key is `redacted-N`, N its place.
fn redact(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (n, (k, mut v)) in std::mem::take(m).into_iter().enumerate() {
                if redacts(&k) && !v.is_null() {
                    v = Value::String("redacted".into());
                } else {
                    redact(&mut v);
                }
                out.insert(if is_id(&k) { format!("redacted-{n}") } else { k }, v);
            }
            *m = out;
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        Value::String(s) if is_id(s) || s.to_ascii_lowercase().contains("bearer ") => *s = "redacted".into(),
        _ => {}
    }
}

/// `answer` with each event's data redacted, and the id headers; every
/// other line as it came.
fn redacted(answer: &[u8]) -> Vec<u8> {
    let (head, body) = split(answer);
    let mut out = Vec::new();
    for l in head.split_inclusive("\r\n") {
        match l.split_once(':') {
            Some((k, _)) if KEPT[9..].contains(&k) => out.extend_from_slice(format!("{k}: redacted\r\n").as_bytes()),
            _ => out.extend_from_slice(l.as_bytes()),
        }
    }
    // a refusal's body is JSON, not events: redacted whole
    if let Ok(mut v) = serde_json::from_slice::<Value>(body) {
        redact(&mut v);
        out.extend_from_slice(v.to_string().as_bytes());
        return out;
    }
    for l in body.split_inclusive(|b| *b == b'\n') {
        let data = l.strip_prefix(b"data: ").map(|d| d.strip_suffix(b"\n").unwrap_or(d));
        match data.and_then(|d| serde_json::from_slice::<Value>(d).ok()) {
            Some(mut v) => {
                redact(&mut v);
                out.extend_from_slice(b"data: ");
                out.extend_from_slice(v.to_string().as_bytes());
                out.push(b'\n');
            }
            // an event's name and the blank line after an event
            None if l.trim_ascii().is_empty() || l.starts_with(b"event: ") => out.extend_from_slice(l),
            // any other line, as data that is not JSON, can hold what the
            // record must not: it is left out
            None => {}
        }
    }
    out
}

/// The live run: Unix only, as the temporary home links the login.
#[cfg(unix)]
mod live {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use collab::harness::Kind;
    use collab::harness::openai::auth;
    use collab::http;
    use collab::platform::paths::Paths;
    use collab::runtime::server;
    use collab::{
        agents::{Agent, Options},
        runtime::member::AgentEvent,
    };

    /// The smallest model, as real_codex runs.
    const MODEL: &str = "openai/gpt-6-luna";
    /// The live requests one run may send, the models' GET at the
    /// member's start and its turns' requests together; 0: no run is
    /// approved. Each run needs the user's OK for a count.
    /// A live run sent the GET and 5: the brief has turn 1 call read
    /// and query before the shell.
    const BUDGET: usize = 0;

    /// The requests a run with `budget` may send. Err when no run is
    /// approved.
    fn most(budget: usize) -> Result<usize, String> {
        (budget > 0).then_some(budget).ok_or_else(|| "no live run is approved: ask the person for a count, then set BUDGET".into())
    }

    /// The fields of each model in the models' answer that the record
    /// keeps: those an OpenAI turn reads (the whole answer is near 1 MB of
    /// prompts).
    const FIELDS: [&str; 16] = [
        "slug",
        "display_name",
        "visibility",
        "context_window",
        "max_context_window",
        "auto_compact_token_limit",
        "default_reasoning_level",
        "default_reasoning_summary",
        "supports_reasoning_summaries",
        "truncation_policy",
        "shell_type",
        "apply_patch_tool_type",
        "prefer_websockets",
        "use_responses_lite",
        "supports_parallel_tool_calls",
        "supported_in_api",
    ];

    /// The models' answer `text` as the record keeps it: each in models[]
    /// with only `FIELDS`, redacted.
    fn models_record(text: &str) -> String {
        let all: Value = serde_json::from_str(text).unwrap_or_else(|_| Value::String(format!("not JSON, {} bytes", text.len())));
        let mut list: Value = all["models"]
            .as_array()
            .map(|ms| Value::Array(ms.iter().map(|m| Value::Object(FIELDS.iter().map(|f| (f.to_string(), m[f].clone())).collect())).collect()))
            .unwrap_or(all);
        redact(&mut list);
        serde_json::to_string_pretty(&list).unwrap()
    }

    /// An answer after which the run stops, GET's or POST's: a 401, a 403
    /// or a subscription_sharing_* error.
    fn refusal(status: u16, answer: &[u8]) -> bool {
        matches!(status, 401 | 403) || answer.windows(21).any(|w| w == b"subscription_sharing_")
    }

    /// The local proxy: each request goes on to `service` as it came, GET
    /// as GET, POST as POST, and its answer comes back as it came. A
    /// POST's answer is kept whole in `answers` once it ended; the models'
    /// GET's is written to `models` as `models_record` has it. It counts
    /// and records only: the member reads its own login, so the token is
    /// in no environment its shell calls inherit.
    struct Proxy {
        url: String,
        /// The POSTs sent on.
        asked: Arc<AtomicUsize>,
        /// The GETs sent on.
        listed: Arc<AtomicUsize>,
        /// The most it sends on, GETs and POSTs together.
        most: usize,
        answers: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl Proxy {
        fn start(service: String, most: usize, models: PathBuf) -> Proxy {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            let (asked, listed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
            let answers = Arc::new(Mutex::new(Vec::new()));
            let (posts, gets, kept) = (asked.clone(), listed.clone(), answers.clone());
            let halt = AtomicBool::new(false);
            let mut sent = 0;
            std::thread::spawn(move || {
                for s in l.incoming() {
                    let Ok(mut s) = s else { return };
                    let mut rd = BufReader::new(s.try_clone().unwrap());
                    let mut line = String::new();
                    rd.read_line(&mut line).unwrap();
                    let mut words = line.split_ascii_whitespace();
                    let get = words.next() == Some("GET");
                    let path = words.next().unwrap().to_owned();
                    let (mut headers, mut len) = (Vec::new(), 0);
                    loop {
                        line.clear();
                        rd.read_line(&mut line).unwrap();
                        let l = line.trim_end();
                        if l.is_empty() {
                            break;
                        }
                        let (k, v) = l.split_once(':').unwrap();
                        let v = v.trim();
                        match k.to_ascii_lowercase().as_str() {
                            "content-length" => len = v.parse().unwrap(),
                            // post writes these itself
                            "host" | "content-type" | "connection" => {}
                            // and get this one too
                            "user-agent" if get => {}
                            _ => headers.push((k.to_owned(), v.to_owned())),
                        }
                    }
                    let mut body = vec![0; len];
                    rd.read_exact(&mut body).unwrap();
                    // after a 401, a 403 or a subscription_sharing_* error
                    // the run stops: no request goes again
                    if halt.load(Ordering::SeqCst) {
                        let _ = s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\n\r\nthe run stopped on a refusal");
                        continue;
                    }
                    if sent >= most {
                        let _ = s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\n\r\nthe test's request limit");
                        continue;
                    }
                    sent += 1;
                    let h: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                    let stop = AtomicBool::new(false);
                    // the models' GET, at the member's start: its answer
                    // whole to the member, the record's part to `models`
                    if get {
                        gets.fetch_add(1, Ordering::SeqCst);
                        let answer =
                            http::get(&format!("{service}{path}"), &h, &stop, Duration::from_secs(30)).and_then(|mut res| Ok((res.status, res.text(1 << 23)?)));
                        let (status, text) = match answer {
                            Ok(a) => a,
                            Err(e) => {
                                let _ = s.write_all(format!("HTTP/1.1 502 Bad Gateway\r\nconnection: close\r\n\r\nproxy: {e}").as_bytes());
                                continue;
                            }
                        };
                        std::fs::write(&models, models_record(&text)).unwrap();
                        println!("real_openai: models HTTP {status}, {} bytes", text.len());
                        if refusal(status, text.as_bytes()) {
                            halt.store(true, Ordering::SeqCst);
                        }
                        let _ = write!(s, "HTTP/1.1 {status} -\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                        continue;
                    }
                    posts.fetch_add(1, Ordering::SeqCst);
                    let mut res = match http::post(&format!("{service}{path}"), &h, &body, &KEPT, &stop, Duration::from_secs(120)) {
                        Ok(res) => res,
                        Err(e) => {
                            let _ = s.write_all(format!("HTTP/1.1 502 Bad Gateway\r\nconnection: close\r\n\r\nproxy: {e}").as_bytes());
                            continue;
                        }
                    };
                    let mut answer = format!("HTTP/1.1 {} -\r\n", res.status).into_bytes();
                    for k in KEPT {
                        if let Some(v) = res.header(k) {
                            answer.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
                        }
                    }
                    answer.extend_from_slice(b"content-type: text/event-stream\r\nconnection: close\r\n\r\n");
                    let _ = s.write_all(&answer);
                    let mut at = answer.len();
                    while let Ok(true) = res.line(&mut answer) {
                        let _ = s.write_all(&answer[at..]);
                        at = answer.len();
                    }
                    if refusal(res.status, &answer) {
                        halt.store(true, Ordering::SeqCst);
                    }
                    kept.lock().unwrap().push(answer);
                }
            });
            Proxy { url, asked, listed, most, answers }
        }
    }

    /// The proxy's answers, redacted, written in the directory as the
    /// record when the run ends, a failed run too: a failure is fixed
    /// against the record, not by a second run.
    struct Record<'a>(&'a Proxy, PathBuf);

    impl Drop for Record<'_> {
        fn drop(&mut self) {
            // the member reads an answer's end before the service closes
            // it: the proxy keeps it a little after the turn ends
            let end = Instant::now() + Duration::from_secs(30);
            while self.0.answers.lock().unwrap().len() < self.0.asked.load(Ordering::SeqCst).min(self.0.most) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            let dir = &self.1;
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
            for (i, answer) in self.0.answers.lock().unwrap().iter().enumerate() {
                std::fs::write(dir.join(format!("{}.sse", i + 1)), redacted(answer)).unwrap();
            }
        }
    }

    /// A turn's events until it ends, each told to `each`; the error it
    /// ended on.
    fn turn(a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>, mut each: impl FnMut(&AgentEvent)) -> Option<String> {
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            let (_, e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the turn did not end in time");
            each(&e);
            match e {
                AgentEvent::Session(id) => a.session = Some(id),
                AgentEvent::Reply(id) => a.last_reply = id,
                AgentEvent::TurnEnd { is_error, cost, window, error, .. } => {
                    a.on_turn_end(cost, window);
                    return is_error.then_some(error);
                }
                _ => {}
            }
        }
    }

    /// The usage `response.completed` gives: input, cached, output tokens.
    fn usage(sse: &[u8]) -> (u64, u64, u64) {
        let done = events(sse).into_iter().find(|e| e["type"] == "response.completed").expect("no response.completed");
        let u = &done["response"]["usage"];
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        (n(&u["input_tokens"]), n(&u["input_tokens_details"]["cached_tokens"]), n(&u["output_tokens"]))
    }

    /// No live request: the proxy sends the member's token on as it came,
    /// the models' GET as one GET and a turn's POST as a POST,
    /// counts both against the run's most, and what it keeps for the
    /// record holds no token: the models' fields to their file, the POST's
    /// answer to `answers`.
    #[test]
    fn the_proxy_sends_the_token_on_and_keeps_none() {
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = format!("http://{}/v1", up.local_addr().unwrap());
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = heads.clone();
        std::thread::spawn(move || {
            for s in up.incoming() {
                let Ok(mut s) = s else { return };
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let (mut head, mut line) = (String::new(), String::new());
                while rd.read_line(&mut line).unwrap() > 2 {
                    head.push_str(&line);
                    line.clear();
                }
                let get = head.starts_with("GET ");
                seen.lock().unwrap().push(head);
                if get {
                    let body = r#"{"models":[{"slug":"gpt-x","display_name":"X","visibility":"list","context_window":9,"base_instructions":"long prompt"}]}"#;
                    let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                } else {
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nauthorization: Bearer secret\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {}\n\n",
                    );
                }
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let models = tmp.path().join("openai_models.json");
        let proxy = Proxy::start(service, 2, models.clone());
        let stop = AtomicBool::new(false);
        // the member's start: GET COLLAB_OPENAI_URL/models, as models.rs
        let mut res = http::get(&format!("{}/models", proxy.url), &[("Authorization", "Bearer secret")], &stop, Duration::from_secs(5)).unwrap();
        assert_eq!(res.status, 200);
        assert!(res.text(1 << 20).unwrap().contains("long prompt"), "the member has the answer whole");
        let record = std::fs::read_to_string(&models).unwrap();
        assert!(record.contains(r#""slug": "gpt-x""#) && record.contains(r#""context_window": 9"#) && !record.contains("long prompt"), "{record}");
        // the member's URL: COLLAB_OPENAI_URL, then /responses
        let url = format!("{}/responses", proxy.url);
        let mut res = http::post(&url, &[("Authorization", "Bearer secret")], b"{}", &[], &stop, Duration::from_secs(5)).unwrap();
        assert_eq!(res.status, 200);
        let mut rest = Vec::new();
        while let Ok(true) = res.line(&mut rest) {}
        // the run's most reached: the third is not sent on
        let res = http::post(&url, &[("Authorization", "Bearer secret")], b"{}", &[], &stop, Duration::from_secs(5)).unwrap();
        assert_eq!(res.status, 429);
        let heads = heads.lock().unwrap();
        assert_eq!(heads.len(), 2, "{heads:?}");
        assert!(heads[0].starts_with("GET /v1/models ") && heads[0].contains("Authorization: Bearer secret\r\n"), "{}", heads[0]);
        assert_eq!(heads[0].to_ascii_lowercase().matches("\r\nuser-agent: collab/").count(), 1, "{}", heads[0]);
        assert!(heads[1].starts_with("POST /v1/responses ") && heads[1].contains("Authorization: Bearer secret\r\n"), "{}", heads[1]);
        assert_eq!((proxy.listed.load(Ordering::SeqCst), proxy.asked.load(Ordering::SeqCst)), (1, 1));
        let end = Instant::now() + Duration::from_secs(5);
        while proxy.answers.lock().unwrap().is_empty() {
            assert!(Instant::now() < end, "no answer kept");
            std::thread::sleep(Duration::from_millis(10));
        }
        let kept = proxy.answers.lock().unwrap();
        let kept = String::from_utf8_lossy(&kept[0]);
        assert!(!kept.contains("secret") && !kept.to_ascii_lowercase().contains("authorization"), "{kept}");
    }

    #[test]
    #[ignore = "a live request on the ChatGPT login: cargo nextest run --test it real_openai:: --run-ignored only"]
    fn an_openai_member_takes_a_live_turn_with_a_shell_call() {
        run(BUDGET, auth::SERVICE);
    }

    /// No live request: a 401 with fake credentials in its body goes to
    /// the record redacted, and the proxy sends nothing on after it.
    #[test]
    fn a_refusal_is_recorded_redacted_and_ends_the_run() {
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = format!("http://{}/v1", up.local_addr().unwrap());
        let came = Arc::new(AtomicUsize::new(0));
        let seen = came.clone();
        std::thread::spawn(move || {
            for s in up.incoming() {
                let Ok(mut s) = s else { return };
                seen.fetch_add(1, Ordering::SeqCst);
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                while rd.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let body = r#"{"error":{"message":"Bearer fake-header is invalid","refresh_token":"fake-refresh"}}"#;
                let _ = s.write_all(format!("HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let proxy = Proxy::start(service, 5, tmp.path().join("openai_models.json"));
        let record = Record(&proxy, tmp.path().join("rec"));
        let stop = AtomicBool::new(false);
        let url = format!("{}/responses", proxy.url);
        for want in [401, 429] {
            let mut res = http::post(&url, &[("Authorization", "Bearer fake-header")], b"{}", &[], &stop, Duration::from_secs(5)).unwrap();
            assert_eq!(res.status, want);
            let mut rest = Vec::new();
            while let Ok(true) = res.line(&mut rest) {}
        }
        drop(record);
        assert_eq!(came.load(Ordering::SeqCst), 1, "a request went on after the 401");
        let files: Vec<_> = std::fs::read_dir(tmp.path().join("rec")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let text = std::fs::read_to_string(&files[0]).unwrap();
        assert!(text.starts_with("HTTP/1.1 401") && !text.contains("fake-"), "{text}");
    }

    /// No live request: a models' GET refused with a 400
    /// subscription_sharing_* ends the run as a POST's refusal does: the
    /// member's next POST does not go on.
    #[test]
    fn a_refused_models_list_ends_the_run() {
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = format!("http://{}/v1", up.local_addr().unwrap());
        let came = Arc::new(AtomicUsize::new(0));
        let seen = came.clone();
        std::thread::spawn(move || {
            for s in up.incoming() {
                let Ok(mut s) = s else { return };
                seen.fetch_add(1, Ordering::SeqCst);
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                while rd.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let body = r#"{"error":{"code":"subscription_sharing_unsupported_capability"}}"#;
                let _ = write!(s, "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let proxy = Proxy::start(service, 5, tmp.path().join("openai_models.json"));
        let stop = AtomicBool::new(false);
        let res = http::get(&format!("{}/models", proxy.url), &[("Authorization", "Bearer fake-header")], &stop, Duration::from_secs(5)).unwrap();
        assert_eq!(res.status, 400);
        let res =
            http::post(&format!("{}/responses", proxy.url), &[("Authorization", "Bearer fake-header")], b"{}", &[], &stop, Duration::from_secs(5)).unwrap();
        assert_eq!(res.status, 429);
        assert_eq!(came.load(Ordering::SeqCst), 1, "a request went on after the refused GET");
    }

    /// No live request: with no run approved, the run stops before the
    /// login, the models' GET and the member's first request.
    #[test]
    fn a_run_with_no_budget_sends_nothing() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = format!("http://{}/v1", l.local_addr().unwrap());
        let ran = std::panic::catch_unwind(|| run(0, &service));
        let why = ran.expect_err("the run went on");
        assert!(why.downcast_ref::<String>().is_some_and(|w| w.starts_with("no live run is approved")), "{why:?}");
        l.set_nonblocking(true).unwrap();
        assert!(l.accept().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock), "a request came");
    }

    /// The live run against `service`, with `budget` requests in all.
    fn run(budget: usize, service: &str) {
        // approved, else the run stops before any request
        let most = most(budget).unwrap_or_else(|why| panic!("{why}"));
        // signed in, else the run stops before any request
        auth::signed_in().unwrap_or_else(|why| panic!("{why}"));

        // the models the account lists come with the
        // member's start, one GET through the proxy, which records them
        let proxy = Proxy::start(service.into(), most, fixtures().with_file_name("openai_models.json"));
        let _record = Record(&proxy, fixtures());

        // the member sends its requests to the proxy, with its own login;
        // an empty codex home holds no thread to go on with
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join("codex");
        std::fs::create_dir(&codex).unwrap();
        // the one test here that reads the environment
        unsafe {
            std::env::set_var("CODEX_HOME", &codex);
            std::env::set_var("COLLAB_OPENAI_URL", &proxy.url);
        }
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let paths = Paths::new(root.clone(), tmp.path().join("sock"));
        let (hub, _server) = server::start(&paths).unwrap();
        let opts = Options { model: None, permission_mode: None, human: "user".into(), resume: Vec::new(), name: None, hub: Some(hub) };
        let mut a = Agent::new("alice", root, None, None);
        a.model = Some(MODEL.into());
        // low effort sent no reasoning item
        a.effort = Some("medium".into());
        a.harness = Kind::of(a.model.as_deref());
        assert_eq!(a.harness, Kind::OpenAi);
        let (tx, rx) = channel();

        // turn 1: one shell call, its output, the answer
        let mark = "native-pilot-42";
        let ask = format!("Run the shell command `echo {mark}` with the shell tool. Then reply with its output only.");
        a.tell(0, ask, &paths, &opts, 0, &tx).unwrap();
        let (mut text, mut calls, mut result, mut context) = (String::new(), Vec::new(), String::new(), 0);
        let failed = turn(&mut a, &rx, |e| match e {
            AgentEvent::Text(t) => text.push_str(t),
            AgentEvent::ToolUse { name, input, .. } => calls.push((name.clone(), input.clone())),
            AgentEvent::ToolResult { text, .. } => result.push_str(text),
            AgentEvent::Context(n, _) => context = *n,
            _ => {}
        });
        assert!(failed.is_none(), "turn 1 failed: {failed:?}");
        // the group's brief may have it read the group first
        let shell: Vec<_> = calls.iter().filter(|(name, _)| name == "shell").collect();
        assert!(matches!(&shell[..], [(_, input)] if input["command"].as_str().is_some_and(|c| c.contains(mark))), "calls: {calls:?}");
        assert!(result.contains(mark), "the command's output: {result:?}");
        assert!(text.contains(mark), "the answer: {text:?}");
        assert!(context > 0, "no usage");

        // turn 2: the same prefix, so the prompt cache serves it
        a.tell(0, "Reply with OK only.".into(), &paths, &opts, 0, &tx).unwrap();
        let failed = turn(&mut a, &rx, |_| {});
        assert!(failed.is_none(), "turn 2 failed: {failed:?}");

        // no compaction: this path refuses compaction_trigger (HTTP 400,
        // subscription_sharing_unsupported_capability, param input; the
        // first live run)
        a.kill();

        // the member reads an answer's end before the service closes it:
        // the proxy keeps it a little after the turn ends
        let end = Instant::now() + Duration::from_secs(30);
        while proxy.answers.lock().unwrap().len() < proxy.asked.load(Ordering::SeqCst).min(most) {
            assert!(Instant::now() < end, "an answer did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
        let answers = proxy.answers.lock().unwrap().clone();
        assert_eq!(proxy.listed.load(Ordering::SeqCst), 1, "the models' GETs");
        assert!((3..most).contains(&answers.len()), "{} requests", answers.len());
        // the first answer's reasoning comes back encrypted, and the second
        // request, which sends it back, is answered
        let reasoning = events(split(&answers[0]).1).iter().any(|e| {
            e["type"] == "response.output_item.done"
                && e["item"]["type"] == "reasoning"
                && e["item"]["encrypted_content"].as_str().is_some_and(|s| !s.is_empty())
        });
        println!("real_openai: encrypted reasoning in the first answer: {reasoning}");
        let mut total = (0, 0, 0);
        for (i, answer) in answers.iter().enumerate() {
            let (head, body) = split(answer);
            assert!(head.starts_with("HTTP/1.1 200"), "answer {i}: {head}");
            let (input, cached, output) = usage(body);
            println!("real_openai: request {} input {input} cached {cached} output {output}", i + 1);
            total = (total.0 + input, total.1 + cached, total.2 + output);
        }
        println!("real_openai: {} requests, input {} cached {} output {}", answers.len(), total.0, total.1, total.2);
        // turn 2 reads the cache that turn 1's first request wrote; within
        // a turn, requests a second apart read none (a live run:
        // [0, 0, 0, 0, 4224])
        let cached: Vec<u64> = answers.iter().map(|a| usage(split(a).1).1).collect();
        assert!(cached.last().is_some_and(|&c| c > 0), "the prompt cache read per request: {cached:?}");
    }
}

/// The record's answers, in their order.
fn record() -> Vec<Vec<u8>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(fixtures()).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert!(files.len() >= 3, "{files:?}");
    files.iter().map(|f| std::fs::read(f).unwrap()).collect()
}

/// The fake service in openai.rs sends these events and fields; each is
/// in the live record, so a test on the fake reads what the service sends.
#[test]
fn the_fake_service_sends_what_the_live_one_sent() {
    let answers = record();
    let all: Vec<Value> = answers.iter().flat_map(|a| events(split(a).1)).collect();
    let of = |kind: &'static str| all.iter().filter(move |e| e["type"] == kind);
    assert!(of("response.output_text.delta").all(|e| e["delta"].is_string()));
    assert!(of("response.output_text.delta").next().is_some());
    assert!(of("response.output_item.done").any(|e| e["item"]["type"] == "message" && e["item"]["role"] == "assistant"));
    let call = of("response.output_item.done").find(|e| e["item"]["type"] == "function_call").expect("no function_call");
    for field in ["call_id", "name", "arguments"] {
        assert!(call["item"][field].is_string(), "function_call.{field}: {call}");
    }
    let usage = &of("response.completed").next().expect("no response.completed")["response"]["usage"];
    for field in ["input_tokens", "output_tokens"] {
        assert!(usage[field].is_u64(), "usage.{field}: {usage}");
    }
    assert!(usage["input_tokens_details"]["cached_tokens"].is_u64(), "{usage}");

    // and the parser reads each answer as it came, from a local server
    for (i, answer) in answers.into_iter().enumerate() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/responses", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            while rd.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            // the body too: Windows resets a socket closed with unread bytes
            rd.read_exact(&mut [0; 2]).unwrap();
            let _ = s.write_all(&answer);
        });
        let mut items = 0;
        let got = responses::stream(Route::Plan, &url, &[], b"{}", &AtomicBool::new(false), Duration::from_secs(10), |e| {
            if let Event::Item(..) = e {
                items += 1;
            }
        });
        let used = got.unwrap_or_else(|e| panic!("answer {i}: {e}"));
        assert!(items > 0 && used.input > 0, "answer {i}: items {items}, {used:?}");
    }
}

/// The record holds no id, as a key or as a value, and each part that
/// says who or what is redacted.
#[test]
fn the_record_holds_no_id() {
    fn walk(v: &Value, at: &str, bad: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if is_id(k) {
                        bad.push(format!("{at}: the key {k}"));
                    }
                    if REDACT.contains(&k.as_str()) && !(v.is_null() || v == "redacted") {
                        bad.push(format!("{at}.{k}: {v}"));
                    }
                    walk(v, &format!("{at}.{k}"), bad);
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, at, bad)),
            Value::String(s) if is_id(s) => bad.push(format!("{at}: {s}")),
            _ => {}
        }
    }
    let mut bad = Vec::new();
    for (i, answer) in record().iter().enumerate() {
        let (head, body) = split(answer);
        for k in &KEPT[9..] {
            if let Some(l) = head.lines().find(|l| l.starts_with(&format!("{k}:"))) {
                assert_eq!(l, format!("{k}: redacted"), "answer {i}");
            }
        }
        for e in events(body) {
            walk(&e, &format!("answer {i}"), &mut bad);
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn the_record_written_holds_no_credential_and_keeps_the_usage() {
    let data = serde_json::json!({"type": "response.completed", "response": {
        "auth": {"Access_Token": "fake-access", "REFRESH_TOKEN": "fake-refresh", "id_token": "fake-id"},
        "echo": [{"Authorization": "Bearer fake-header"}, "bearer fake-loose"],
        "usage": {"input_tokens": 120, "input_tokens_details": {"cached_tokens": 96}, "output_tokens": 7}}});
    let answer = format!("HTTP/1.1 200 -\r\nx-request-id: req_1\r\n\r\ndata: {data}\n\n");
    let out = redacted(answer.as_bytes());
    let text = String::from_utf8(out.clone()).unwrap();
    for secret in ["fake-access", "fake-refresh", "fake-id", "fake-header", "fake-loose", "req_1"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    let done = &events(split(&out).1)[0];
    let u = &done["response"]["usage"];
    assert_eq!((&u["input_tokens"], &u["input_tokens_details"]["cached_tokens"], &u["output_tokens"]), (&120.into(), &96.into(), &7.into()));
}

/// A refusal's JSON body is redacted as an event's data is, and a line that
/// is not an event's JSON is left out.
#[test]
fn the_record_of_a_refusal_holds_no_credential() {
    let refusal = "HTTP/1.1 401 -\r\n\r\n{\"error\": {\"message\": \"the token Bearer fake-header is invalid\", \"access_token\": \"fake-access\", \"code\": \"invalid_token\"}}";
    let text = String::from_utf8(redacted(refusal.as_bytes())).unwrap();
    assert!(!text.contains("fake-") && text.contains("invalid_token"), "{text}");
    let stream = "HTTP/1.1 200 -\r\n\r\nevent: response.created\ndata: {\"type\": \"response.created\"}\n\ndata: fake-token not JSON\nfake-loose\n\n";
    let text = String::from_utf8(redacted(stream.as_bytes())).unwrap();
    assert_eq!(text, "HTTP/1.1 200 -\r\n\r\nevent: response.created\ndata: {\"type\":\"response.created\"}\n\n\n");
}

#[test]
fn redact_takes_ids_out_of_keys_and_values() {
    let mut v = serde_json::json!({"attribution": {"items": {"fc_0ced5d054a1bb3ac016b17e7": {"input_tokens": 15}}},
        "id": "resp_1", "note": "msg_0ced5d054a1bb3ac016b17e7", "call_id": null, "input_tokens": 3, "cache_write_tokens": 0});
    redact(&mut v);
    assert_eq!(
        v,
        serde_json::json!({"attribution": {"items": {"redacted-0": {"input_tokens": 15}}},
            "id": "redacted", "note": "redacted", "call_id": null, "input_tokens": 3, "cache_write_tokens": 0})
    );
}
