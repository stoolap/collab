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

//! The sign-in against a fake authorization server on this machine, with a
//! fake RSA key (tests/fixtures/fake-login-rsa.pk8): no request leaves it.

use super::*;
use std::collections::VecDeque;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::json;

use super::super::auth::{Failure, Login};
use super::refresh::missing;

const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/fake-login-rsa.pk8");
const CLIENT: &str = "oaiapp_test1";

#[test]
fn credential_selection_prefers_plan_then_the_environment_then_the_saved_key() {
    use super::super::api_key::{ApiKey, Saved};
    use super::super::auth::{Credential, credential_in};

    let dir = tempfile::tempdir().unwrap();
    let store = || Store { dir: dir.path().to_owned(), issuer: ISSUER.to_owned() };
    let choose = |read_env: fn() -> Result<String, std::env::VarError>| credential_in(dir.path(), Signed::before_api_at(store()), read_env);
    let no_env = || Err(std::env::VarError::NotPresent);
    let env_key = || Ok("fake-env-key".to_owned());
    let stop = AtomicBool::new(false);

    assert!(matches!(choose(no_env), Err(Failure::SignIn(_))));
    assert!(matches!(choose(env_key), Ok(Credential::Api { from_env: true, models: None, .. })));
    Saved { key: ApiKey::parse("fake-file-key".to_owned()).unwrap(), models: Some(vec!["model-for-file-key".to_owned()]) }.write(dir.path()).unwrap();

    sign_in_fake(dir.path());
    assert!(matches!(choose(env_key), Ok(Credential::Plan(_))));
    sign_out_fake(dir.path(), false);
    // Reload both files, as a restarted process does. A permanent refusal
    // still blocks the environment and saved API keys.
    assert!(matches!(choose(env_key), Err(Failure::SignIn(_))));
    sign_out_fake(dir.path(), true);
    let Credential::Api { mut key, from_env: true, models: None } = choose(env_key).unwrap() else { panic!("expected environment key") };
    assert_eq!(key.access(&stop).unwrap(), "fake-env-key");
    let Credential::Api { mut key, from_env: false, models: Some(ids) } = choose(no_env).unwrap() else { panic!("expected saved key and its catalog") };
    assert_eq!(key.access(&stop).unwrap(), "fake-file-key");
    assert_eq!(ids, ["model-for-file-key"]);
    std::fs::write(dir.path().join(FILE), "invalid").unwrap();
    assert!(choose(env_key).is_err());
}

fn key() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(KEY).unwrap()
}

fn jwks() -> Value {
    let k: RsaPublicKeyComponents<Vec<u8>> = key().public().into();
    json!({"keys": [{"kty": "RSA", "kid": "k1", "alg": "RS256", "n": b64(&k.n), "e": b64(&k.e)}]})
}

/// A JWT with `head`, signed with the fake key when it says RS256.
fn jwt(head: Value, claims: Value) -> String {
    let signed = format!("{}.{}", b64(head.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let mut sig = vec![0; key().public().modulus_len()];
    if head["alg"] == "RS256" {
        key().sign(&RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), signed.as_bytes(), &mut sig).unwrap();
    }
    format!("{signed}.{}", b64(&sig))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The claims of an ID token from `iss` for this attempt's `nonce`.
fn claims(iss: &str, nonce: &str) -> Value {
    json!({"iss": iss, "aud": CLIENT, "exp": now() + 600, "iat": now(), "nonce": nonce, "sub": "user-1", "email": "a@example.com"})
}

fn id_token(iss: &str, nonce: &str) -> String {
    jwt(json!({"alg": "RS256", "kid": "k1"}), claims(iss, nonce))
}

type Answers = Arc<Mutex<VecDeque<(u16, String)>>>;

/// A fake authorization server: its keys, and the answers its token and
/// revocation endpoints give in turn; each request's path and body kept.
struct Fake {
    url: String,
    log: Arc<Mutex<Vec<(String, String)>>>,
    keys: Answers,
    token: Answers,
    revoke: Answers,
}

impl Fake {
    fn start() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let f = Fake { url, log: Arc::default(), keys: Arc::default(), token: Arc::default(), revoke: Arc::default() };
        let (log, keys, token, revoke) = (f.log.clone(), f.keys.clone(), f.token.clone(), f.revoke.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line.split_ascii_whitespace().nth(1).unwrap_or("").to_owned();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                log.lock().unwrap().push((path.clone(), String::from_utf8(body).unwrap()));
                let (status, text) = match path.as_str() {
                    "/.well-known/jwks.json" => keys.lock().unwrap().pop_front().unwrap_or_else(|| (200, jwks().to_string())),
                    "/api/accounts/oauth/token" => token.lock().unwrap().pop_front().unwrap_or((500, "{}".into())),
                    "/api/accounts/oauth/revoke" => revoke.lock().unwrap().pop_front().unwrap_or((500, "{}".into())),
                    _ => (404, "{}".into()),
                };
                let _ = write!(s, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
            }
        });
        f
    }

    fn store(&self, dir: &tempfile::TempDir) -> Store {
        Store { dir: dir.path().to_owned(), issuer: self.url.clone() }
    }

    fn answer_token(&self, status: u16, body: Value) {
        self.token.lock().unwrap().push_back((status, body.to_string()));
    }

    fn answer_revoke(&self, status: u16) {
        self.revoke.lock().unwrap().push_back((status, String::new()));
    }

    /// The requests to `path`, by their bodies' pairs.
    fn sent(&self, path: &str) -> Vec<Vec<(String, String)>> {
        self.log.lock().unwrap().iter().filter(|(p, _)| p == path).map(|(_, b)| params(b)).collect()
    }
}

fn pair<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
    p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

/// A signed-in record whose access token ends at `end`.
fn signed(end: i64) -> Record {
    Record {
        host_id: "urn:uuid:h".into(),
        client_id: Some(CLIENT.into()),
        subject: Some("user-1".into()),
        email: Some("a@example.com".into()),
        access_token: Some("at-1".into()),
        refresh_token: Some("rt-1".into()),
        scopes: SCOPE.split(' ').map(str::to_owned).collect(),
        expires_at: Some(end),
        ..Record::default()
    }
}

/// The old kept plan login versus the new per-turn selection and
/// pre-request identity check. Both use a local record with a fake token.
#[test]
#[ignore]
fn plan_request_start_cost() {
    use super::super::auth::CurrentPlan;
    use std::hint::black_box;
    use std::sync::atomic::Ordering::Relaxed;

    let home = tempfile::tempdir().unwrap();
    let store = || Store { dir: home.path().to_owned(), issuer: ISSUER.to_owned() };
    store().write(&signed(now() + 3600)).unwrap();
    let plan = || Signed::before_api_at(store()).unwrap().unwrap();
    let mut kept = plan();
    let stop = AtomicBool::new(false);
    let after = std::env::var("AFTER").as_deref() == Ok("1");
    let n: u64 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(10000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        let token = if after { CurrentPlan(Box::new(plan())).access(&stop) } else { kept.access(&stop) };
        black_box(token.unwrap());
    }
    if n > 0 {
        let elapsed = start.elapsed() / n as u32;
        let allocs = (crate::ALLOCS.load(Relaxed) - allocs) / n;
        let bytes = (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n;
        println!("plan request start: {allocs} allocations, {bytes} bytes, {elapsed:?}");
    }
}

fn granted(access: &str, refresh: &str) -> Value {
    json!({"access_token": access, "refresh_token": refresh, "token_type": "Bearer", "expires_in": 3600, "scope": SCOPE})
}

const TOKEN: &str = "/api/accounts/oauth/token";
const REVOKE: &str = "/api/accounts/oauth/revoke";

#[test]
fn a_first_sign_in_registers_collab_and_keeps_the_issued_client() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    store.write(&Record { host_id: host_id().unwrap(), signed_out_at: Some("2026-12-08T21:00:00Z".into()), ..Record::default() }).unwrap();
    let rec = store.read().unwrap().unwrap();
    let a = begin(&store, &rec, 1234).unwrap();
    let (base, q) = a.url.split_once('?').unwrap();
    assert_eq!(base, format!("{}/api/accounts/authorize", f.url));
    let q = params(q);
    for (k, v) in [
        ("client_id", DYNAMIC),
        ("agent_name_hint", "collab"),
        ("response_type", "code"),
        ("redirect_uri", "http://127.0.0.1:1234/auth/callback"),
        ("scope", SCOPE),
        ("resource", "https://api.openai.com/v1"),
        ("code_challenge_method", "S256"),
        ("ext_agent_host_id", &rec.host_id),
        ("state", &a.state),
        ("nonce", &a.nonce),
    ] {
        assert_eq!(pair(&q, k), Some(v), "{k}");
    }
    assert_eq!(pair(&q, "code_challenge"), Some(b64(&Sha256::digest(a.verifier.as_bytes()))).as_deref());
    assert_eq!(pair(&q, "id_token_hint"), None);

    let mut g = granted("at-1", "rt-1");
    g["id_token"] = id_token(&f.url, &a.nonce).into();
    f.answer_token(200, g);
    let stop = AtomicBool::new(false);
    let answer = format!("code=C1&state={}&client_id={CLIENT}&scope=openid", a.state);
    // after the person's sign-out: a new sign-in ends it
    let rec = finish(&store, rec, &a, &answer, &stop).unwrap();
    assert!(rec.signed_out_at.is_none());
    let generation = rec.signed_in_at.as_deref().unwrap();
    assert_eq!(generation.split_once('.').unwrap().1.len(), 10);
    assert!(generation.ends_with('Z'));
    assert_eq!(rec.client_id.as_deref(), Some(CLIENT));
    assert_eq!((rec.subject.as_deref(), rec.email.as_deref()), (Some("user-1"), Some("a@example.com")));
    assert!(rec.expires_at.unwrap() > now() + 3500);
    let sent = f.sent(TOKEN);
    assert_eq!(sent.len(), 1);
    for (k, v) in [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT),
        ("code", "C1"),
        ("code_verifier", &a.verifier),
        ("redirect_uri", "http://127.0.0.1:1234/auth/callback"),
        ("resource", "https://api.openai.com/v1"),
    ] {
        assert_eq!(pair(&sent[0], k), Some(v), "{k}");
    }
    let file = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!file.contains(DYNAMIC), "{file}");
    assert_eq!(store.read().unwrap().unwrap().refresh_token.as_deref(), Some("rt-1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn a_later_sign_in_goes_with_the_kept_client_and_its_hints() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let mut rec = signed(0);
    rec.sign_out();
    let a = begin(&store, &rec, 1455).unwrap();
    let q = params(a.url.split_once('?').unwrap().1);
    assert_eq!(pair(&q, "client_id"), Some(CLIENT));
    assert_eq!(pair(&q, "id_token_hint"), None, "the address is printed: no ID token in it");
    assert_eq!(pair(&q, "login_hint"), Some("a@example.com"));
    assert_eq!(pair(&q, "agent_name_hint"), None);
    let stop = AtomicBool::new(false);

    // another client in the answer: nothing is exchanged
    let other = format!("code=C1&state={}&client_id=oaiapp_other", a.state);
    assert!(finish(&store, rec.clone(), &a, &other, &stop).unwrap_err().as_str().contains("callback_client_mismatch"));
    assert!(f.sent(TOKEN).is_empty());

    // no client in the answer: the kept one; another account is refused
    let mut c = claims(&f.url, &a.nonce);
    c["sub"] = "user-2".into();
    let mut g = granted("at-2", "rt-2");
    g["id_token"] = jwt(json!({"alg": "RS256", "kid": "k1"}), c).into();
    f.answer_token(200, g);
    let err = finish(&store, rec.clone(), &a, &format!("code=C1&state={}", a.state), &stop).unwrap_err();
    assert!(err.as_str().contains("This is not the ChatGPT account registered with Collab"), "{err}");
    assert_eq!(pair(&f.sent(TOKEN)[0], "client_id"), Some(CLIENT));
    assert!(store.read().unwrap().is_none());
}

#[test]
fn each_attempt_has_its_own_state_nonce_and_verifier() {
    let store = Store { dir: PathBuf::new(), issuer: ISSUER.into() };
    let rec = Record { host_id: "h".into(), ..Record::default() };
    let (a, b) = (begin(&store, &rec, 1).unwrap(), begin(&store, &rec, 1).unwrap());
    assert!(a.state != b.state && a.nonce != b.nonce && a.verifier != b.verifier);
    assert!(a.verifier.len() >= 43, "PKCE wants 43 to 128 characters");
}

#[test]
fn a_wrong_state_or_a_refusal_exchanges_nothing() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let rec = Record { host_id: "h".into(), ..Record::default() };
    let a = begin(&store, &rec, 1).unwrap();
    let stop = AtomicBool::new(false);
    let err = finish(&store, rec.clone(), &a, &format!("code=C&state=x&client_id={CLIENT}"), &stop).unwrap_err();
    assert!(err.as_str().contains("callback_state_mismatch"), "{err}");
    let err = finish(&store, rec.clone(), &a, &format!("error=access_denied&state={}", a.state), &stop).unwrap_err();
    assert!(err.as_str().contains("access_denied"), "{err}");
    let err = finish(&store, rec, &a, &format!("code=C&state={}&client_id={DYNAMIC}", a.state), &stop).unwrap_err();
    assert!(err.as_str().contains("callback_missing_client"), "{err}");
    assert!(f.log.lock().unwrap().is_empty());
}

#[test]
fn an_id_token_is_checked_before_anything_is_kept() {
    let (iss, keys) = ("https://auth.example", jwks());
    let check = |t: &str| verify(t, &keys, iss, CLIENT, "n1", now()).map(|c| c.sub);
    assert_eq!(check(&id_token(iss, "n1")).unwrap(), "user-1");
    let with = |k: &str, v: Value| {
        let mut c = claims(iss, "n1");
        c[k] = v;
        jwt(json!({"alg": "RS256", "kid": "k1"}), c)
    };
    let good = id_token(iss, "n1");
    let (h, rest) = good.split_once('.').unwrap();
    let tampered = format!("{h}.{}.{}", b64(claims(iss, "n1").to_string().replace("user-1", "user-9").as_bytes()), rest.split_once('.').unwrap().1);
    for (t, why) in [
        (jwt(json!({"alg": "none", "kid": "k1"}), claims(iss, "n1")), "id_token_algorithm"),
        (jwt(json!({"alg": "HS256", "kid": "k1"}), claims(iss, "n1")), "id_token_algorithm"),
        (jwt(json!({"alg": "RS256", "kid": "k2"}), claims(iss, "n1")), "id_token_key_unknown"),
        (jwt(json!({"alg": "RS256"}), claims(iss, "n1")), "id_token_key_missing"),
        (tampered, "id_token_signature"),
        (with("iss", "https://other.example".into()), "id_token_issuer"),
        (with("aud", "oaiapp_other".into()), "id_token_audience"),
        (with("exp", (now() - 1).into()), "id_token_expired"),
        (with("nonce", "n2".into()), "id_token_nonce"),
        ("a.b".into(), "id_token_format"),
    ] {
        let err = check(&t).unwrap_err();
        assert_eq!(err, why);
    }
    assert!(check(&with("aud", json!(["x", CLIENT]))).is_ok());
}

#[test]
fn a_refused_code_never_copies_provider_text_into_a_notice_or_log() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let rec = Record { host_id: "h".into(), ..Record::default() };
    let a = begin(&store, &rec, 1).unwrap();
    super::super::models::HOME.set(Some(dir.path().to_owned()));
    let log = super::super::failures::path().unwrap();
    std::fs::write(&log, "fixture: existing request log").unwrap();
    const SECRET: &str = "FIXTURE_ACCESS_KEY.valid_code_chars";
    const SENTENCE: &str = "Private fixture sentence returned from the issuer.";
    let echoed = format!("{SENTENCE} SECRET%2BCODE {}", a.verifier);
    let stop = AtomicBool::new(false);
    let query = format!("code=SECRET%2BCODE&state={}&client_id={CLIENT}", a.state);
    // Every body here is synthetic, including the secret made of valid code characters.
    for code in [json!("invalid_grant"), json!(SECRET), json!({"code": SECRET})] {
        let expected = if code == "invalid_grant" { "invalid_grant" } else { "unrecognized code" };
        f.answer_token(400, json!({"error": code, "error_description": echoed}));
        let err = finish(&store, rec.clone(), &a, &query, &stop).unwrap_err();
        let ErrorText::Notice(notice) = &err else { panic!("expected notice: {err}") };
        assert_eq!(notice.detail.code, Some(expected));
        assert!(notice.detail.to_string().contains(expected));
        for secret in [SECRET, SENTENCE, "SECRET", &a.verifier, &a.state] {
            assert!(!err.as_str().contains(secret));
            assert!(!notice.detail.to_string().contains(secret));
        }
        crate::app::signin::assert_safe_refusal(err, expected, &[SECRET, SENTENCE, &a.verifier, &a.state]);
    }
    assert_eq!(std::fs::read_to_string(log).unwrap(), "fixture: existing request log");
    assert!(store.read().unwrap().is_none());
}

#[test]
fn synthetic_token_refusals_have_fixed_sign_in_text_and_actions() {
    let f = Fake::start();
    let home = tempfile::tempdir().unwrap();
    let store = f.store(&home);
    let rec = signed(0);
    let a = begin(&store, &rec, 1455).unwrap();
    let query = form(&[("state", &a.state), ("code", "fixture-code")]);
    let stop = AtomicBool::new(false);
    let refused = "The sign-in code was not accepted. Start a new sign-in and use the return address from that attempt. (sign-in, HTTP 400, invalid_grant)";
    let unknown = "Collab could not complete the sign-in. Start a new sign-in. If it fails again, copy the details for a report.";
    let verify = "Collab could not verify the sign-in. Start a new sign-in. If it fails again, copy the details for a report.";
    for (case, status, body, expected, action) in [
        ("code-grant", 400, r#"{"error":"invalid_grant"}"#, refused.to_owned(), Action::SignInAgain),
        ("code-nested", 400, r#"{"error":{"code":"invalid_grant","message":"fixture message"}}"#, refused.to_owned(), Action::SignInAgain),
        ("code-description", 400, r#"{"error":"invalid_grant","error_description":"{\"fixture\":true}"}"#, refused.to_owned(), Action::SignInAgain),
        (
            "code-client",
            401,
            r#"{"error":"invalid_client"}"#,
            "OpenAI refused Collab's sign-in client. Update Collab, then sign in again. (sign-in, HTTP 401, invalid_client)".into(),
            Action::SignInAgain,
        ),
        ("code-unknown", 400, r#"{"error":"fixture_unknown"}"#, format!("{unknown} (sign-in, HTTP 400, unrecognized code)"), Action::SignInAgain),
        ("code-no-name", 400, r#"{"detail":"fixture message"}"#, format!("{unknown} (sign-in, HTTP 400)"), Action::SignInAgain),
        (
            "code-not-json",
            502,
            "fixture gateway error",
            "OpenAI's sign-in service did not answer. Wait a moment, then try again. (sign-in, HTTP 502)".into(),
            Action::TryAgain,
        ),
        ("code-unreadable", 200, r#"{"access_token":22}"#, format!("{unknown} (sign-in, HTTP 200, token_response_format)"), Action::SignInAgain),
        ("code-no-id", 200, r#"{"access_token":"fixture-access"}"#, format!("{verify} (sign-in, HTTP 200, id_token_missing)"), Action::SignInAgain),
        (
            "code-id-format",
            200,
            r#"{"access_token":"fixture-access","id_token":"fixture-id"}"#,
            format!("{verify} (sign-in, HTTP 200, id_token_format)"),
            Action::SignInAgain,
        ),
    ] {
        f.token.lock().unwrap().push_back((status, body.into()));
        let err = finish(&store, rec.clone(), &a, &query, &stop).unwrap_err();
        assert_eq!(err.as_str(), expected, "{case}");
        assert!(matches!(err, ErrorText::Notice(notice) if notice.action == Some(action)), "{case}");
    }
    assert_eq!(f.sent(TOKEN).len(), 10, "no failed exchange is retried in place");
    assert!(store.read().unwrap().is_none());
}

#[test]
fn issuer_validation_has_one_title_and_keeps_local_detail() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let record = signed(0);
    let a = begin(&store, &record, 1455).unwrap();
    let stop = AtomicBool::new(false);
    let query = form(&[("state", &a.state), ("code", "fixture-code")]);
    for code in ["id_token_algorithm", "id_token_key_unknown", "id_token_issuer", "id_token_audience", "id_token_expired", "id_token_nonce", "account_mismatch"]
    {
        let mut h = json!({"alg": "RS256", "kid": "k1"});
        let mut c = claims(&f.url, &a.nonce);
        match code {
            "id_token_algorithm" => h["alg"] = "fixture-alg".into(),
            "id_token_key_unknown" => h["kid"] = "fixture-unknown-key".into(),
            "id_token_issuer" => c["iss"] = "http://127.0.0.1:1".into(),
            "id_token_audience" => c["aud"] = "fixture-other-client".into(),
            "id_token_expired" => c["exp"] = 1.into(),
            "id_token_nonce" => c["nonce"] = "fixture-other-nonce".into(),
            "account_mismatch" => c["sub"] = "fixture-other-account".into(),
            _ => unreachable!(),
        }
        let mut g = granted("fixture-token", "fixture-refresh");
        g["id_token"] = jwt(h, c).into();
        f.answer_token(200, g);
        let ErrorText::Notice(notice) = finish(&store, record.clone(), &a, &query, &stop).unwrap_err() else { panic!("expected notice for {code}") };
        let title = if code == "account_mismatch" { "This is not the ChatGPT account registered with Collab" } else { "Collab could not verify the sign-in" };
        assert_eq!((notice.title, notice.detail.code, notice.action), (title, Some(code), Some(Action::SignInAgain)));
    }
    assert!(store.read().unwrap().is_none());
}

#[test]
fn an_unavailable_issuer_key_endpoint_reports_its_status_and_keeps_no_new_token() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let rec = Record { host_id: "fixture".into(), ..Default::default() };
    let a = begin(&store, &rec, 1455).unwrap();
    let query = form(&[("state", &a.state), ("code", "fixture-code"), ("client_id", CLIENT)]);
    for body in [json!({}), jwks()] {
        let mut g = granted("fixture-token", "fixture-refresh");
        g["id_token"] = id_token(&f.url, &a.nonce).into();
        f.answer_token(200, g);
        f.keys.lock().unwrap().push_back((503, body.to_string()));
        let error = finish(&store, rec.clone(), &a, &query, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.as_str(), "OpenAI's sign-in service did not answer. Wait a moment, then try again. (sign-in, HTTP 503)");
        assert!(store.read().unwrap().is_none());
    }
    let requests = f.log.lock().unwrap();
    assert_eq!(requests.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["/api/accounts/oauth/token", "/.well-known/jwks.json"].repeat(2));
}

#[test]
fn callback_uses_only_the_exact_entitlement_name() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let rec = Record { host_id: "fixture".into(), ..Default::default() };
    let a = begin(&store, &rec, 1455).unwrap();
    let stop = AtomicBool::new(false);
    let unknown = "Collab could not complete the sign-in";
    for (mut fields, title, code) in [
        (
            vec![("error", "access_denied"), ("error_description", "missing_codex_entitlement")],
            "Codex is not enabled for this workspace",
            "missing_codex_entitlement",
        ),
        (vec![("error", "access_denied"), ("error_description", "missing_codex_entitlement suffix")], unknown, "access_denied"),
        (vec![("error", "fixture_unknown"), ("error_description", "missing_codex_entitlement")], unknown, "unrecognized code"),
        (vec![], unknown, "callback_missing_code"),
        (vec![("code", "fixture-code")], unknown, "callback_missing_client"),
    ] {
        fields.push(("state", &a.state));
        let ErrorText::Notice(notice) = finish(&store, rec.clone(), &a, &form(&fields), &stop).unwrap_err() else { panic!("expected notice for {code}") };
        assert_eq!((notice.title, notice.detail.status, notice.detail.code, notice.action), (title, None, Some(code), Some(Action::SignInAgain)));
        if code == "missing_codex_entitlement" {
            assert_eq!(notice.next, "Choose a workspace with access, or ask its administrator to enable it.");
        }
    }
    assert!(f.log.lock().unwrap().is_empty(), "a refused callback exchanges nothing");
}

fn waiting(a: &Attempt) -> Arc<Waiting> {
    Waiting::new(&a.state, PORT)
}

/// Keeps why each address was refused.
fn refusals(invalid: &mut Vec<BadAddress>) -> impl FnMut(SignInEvent<'_>) -> Result<(), String> {
    |event| {
        let SignInEvent::InvalidAddress(why) = event else { panic!("expected a refusal") };
        invalid.push(why);
        Ok(())
    }
}

/// A sign-in on a host that is not the browser's computer, with a fake OpenAI.
pub(crate) struct Remote {
    /// The sign-in link, as OpenAI's own.
    pub(crate) link: String,
    /// The return's path and query, with the code `SECRET-CODE`.
    pub(crate) target: String,
    pub(crate) state: String,
    pub(crate) stop: Arc<AtomicBool>,
    /// Each change of whether Desktop listens.
    pub(crate) desktop: mpsc::Receiver<bool>,
    pub(crate) end: std::thread::JoinHandle<Result<(String, bool), String>>,
    _home: tempfile::TempDir,
}

impl Remote {
    /// The listener of a sign-in that finds its fixed port taken.
    pub(crate) fn listener() -> TcpListener {
        returns::free_listener().unwrap()
    }

    pub(crate) fn start(listener: TcpListener) -> Self {
        let f = Fake::start();
        let home = tempfile::tempdir().unwrap();
        let store = f.store(&home);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let (link, links) = mpsc::channel();
        let (listens, desktop) = mpsc::channel();
        let end = std::thread::spawn(move || {
            let (_paste, pasted) = mpsc::channel();
            sign_in_with(&store, &listener, &pasted, &stopped, |event| {
                match event {
                    SignInEvent::Address { url, .. } => link.send(url.to_owned()).unwrap(),
                    SignInEvent::DesktopListens(now) => listens.send(now).unwrap(),
                    SignInEvent::InvalidAddress(_) => panic!("no address is refused"),
                }
                Ok(())
            })
            .map_err(String::from)
        });
        let link = links.recv_timeout(Duration::from_secs(5)).unwrap();
        let q = params(link.split_once('?').unwrap().1);
        let state = pair(&q, "state").unwrap().to_owned();
        let mut g = granted("at-1", "rt-1");
        g["id_token"] = id_token(&f.url, pair(&q, "nonce").unwrap()).into();
        f.answer_token(200, g);
        let target = format!("{CALLBACK}?code=SECRET-CODE&state={state}&client_id={CLIENT}");
        Self { link: link.replacen(&f.url, ISSUER, 1), target, state, stop, desktop, end, _home: home }
    }
}

/// A request line sent to `addr`, and the answer.
fn get(addr: std::net::SocketAddr, target: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn the_listener_answers_only_its_callback_and_shows_no_code() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (_tx, rx) = mpsc::channel();
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let a = begin(&f.store(&dir), &Record::default(), addr.port()).unwrap();
    let state = a.state.clone();
    let target = format!("/auth/callback?code=SECRET-CODE&state={state}");
    let t = std::thread::spawn(move || wait(&l, &rx, Instant::now() + Duration::from_secs(10), &AtomicBool::new(false), &waiting(&a), |_| Ok(())));
    for (target, status, message, next) in [
        ("/favicon.ico", "404 Not Found", "This is not a sign-in callback.", "Return to collab to start or retry sign-in."),
        ("/auth/callbackx?code=SECRET-CODE", "404 Not Found", "This is not a sign-in callback.", "Return to collab to start or retry sign-in."),
        (
            "/auth/callback?code=SECRET-CODE&state=SECRET-OLD-STATE",
            "400 Bad Request",
            "This response does not match the current sign-in attempt.",
            "Return to collab for the current sign-in link.",
        ),
        (&target, "200 OK", "Sign-in response received.", "Return to collab to see the result."),
    ] {
        let response = get(addr, target);
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let mut headers = head.split("\r\n");
        assert_eq!(headers.next().unwrap(), format!("HTTP/1.1 {status}"));
        assert_eq!(
            headers.collect::<Vec<_>>(),
            [
                "Content-Type: text/html; charset=utf-8",
                &format!("Content-Length: {}", body.len()),
                "Connection: close",
                "Cache-Control: no-store",
                "Referrer-Policy: no-referrer",
                "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'",
            ]
        );
        // the web palette, so the page matches the web code screen in light and dark
        assert!(body.contains("<h1>collab</h1>") && body.contains(include_str!("../../../../web/src/tsp/theme.css")));
        assert!(body.contains("color: var(--theme-brand)") && body.contains("color-scheme: light dark"));
        // the bloom logo is inline and every platform's interface font is named
        assert_eq!(body.matches("<circle").count(), include_str!("../../../app/logo.svg").matches("<circle").count());
        assert!(["\"Segoe UI\"", "-apple-system", "Inter", "Cantarell", "Roboto", "system-ui"].iter().all(|f| body.contains(f)));
        assert!(body.contains(message) && body.contains(next));
        assert!(!response.contains("SECRET-") && !response.contains(&state));
        assert!(!body.contains("<script") && !body.contains("href=") && !body.contains("src=") && !body.contains("url("));
    }
    // one request only: the wait ends on the first callback; a freed port
    // is not checked, as a parallel test may take it
    assert_eq!(t.join().unwrap().unwrap(), target.split_once('?').unwrap().1);
}

#[test]
fn an_address_pasted_from_another_machine_signs_in_too() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (tx, rx) = mpsc::channel();
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let a = begin(&f.store(&dir), &Record::default(), l.local_addr().unwrap().port()).unwrap();
    tx.send(format!("{}?code=secret&state=wrong", a.redirect)).unwrap();
    tx.send(format!("https://example.test/{}?code=secret&state={}", a.redirect, a.state)).unwrap();
    tx.send(format!("{}?code={}&state={}", a.redirect, "c".repeat(8 << 10), a.state)).unwrap();
    let query = format!("code=c&state={}", a.state);
    tx.send(format!("  {}?{query}#top ", a.redirect)).unwrap();
    let mut invalid = Vec::new();
    let got = wait(&l, &rx, Instant::now() + Duration::from_secs(10), &AtomicBool::new(false), &waiting(&a), refusals(&mut invalid));
    assert_eq!(got.unwrap(), query);
    // each refusal says why
    assert_eq!(invalid, [BadAddress::Attempt, BadAddress::Other("https://[hidden host]/[hidden path]".into()), BadAddress::Long]);
    // with no scheme, or localhost, as an address bar can show it: the
    // same address; the state is checked as before
    let port = l.local_addr().unwrap().port();
    for (pasted, refused) in [
        (format!("localhost:{port}/auth/callback?code=c&state=wrong"), vec![BadAddress::Attempt]),
        (format!("127.0.0.1:{port}/auth/callback?{query}"), vec![]),
        (format!("http://localhost:{port}/auth/callback?{query}"), vec![]),
    ] {
        tx.send(pasted).unwrap();
        let mut invalid = Vec::new();
        if refused.is_empty() {
            let got = wait(&l, &rx, Instant::now() + Duration::from_secs(10), &AtomicBool::new(false), &waiting(&a), refusals(&mut invalid));
            assert_eq!(got.unwrap(), query);
        } else {
            let got = wait(&l, &rx, Instant::now() + Duration::from_millis(300), &AtomicBool::new(false), &waiting(&a), refusals(&mut invalid));
            assert!(got.is_err());
        }
        assert_eq!(invalid, refused);
    }
}

#[test]
fn paste_refusals_do_not_return_credentials() {
    let secret = "HIDDEN";
    for (paste, why) in [
        ("", BadAddress::Blank),
        ("HIDDEN\nHIDDEN", BadAddress::Lines),
        ("HIDDEN", BadAddress::Other("6 characters".into())),
        ("https://auth.openai.com/api/accounts/authorize?state=HIDDEN#HIDDEN", BadAddress::SignInLink("https://auth.openai.com/api/accounts/authorize".into())),
        ("http://127.0.0.1:9/auth/callback?code=HIDDEN", BadAddress::Port("http://127.0.0.1:9/auth/callback".into())),
        ("https://HIDDEN@HIDDEN.test/HIDDEN?code=HIDDEN#HIDDEN", BadAddress::Other("https://[hidden host]/[hidden path]".into())),
        ("http://127.0.0.1:1455/auth/callback?code=HIDDEN&state=correct&%73tate=HIDDEN", BadAddress::Attempt),
        ("http://127.0.0.1:1455/auth/callback?code=HIDDEN&state=correct&%63ode=%zz", BadAddress::Attempt),
    ] {
        let got = pasted_query(paste, 1455, "correct").unwrap_err();
        assert_eq!(got, why);
        assert!(!got.says(1455).contains(secret));
    }
}

/// A sign-in's end, and what it wrote.
type Ended = std::thread::JoinHandle<(Result<String, String>, String)>;

/// A sign-in with no browser, run on a thread: the address it printed,
/// the paste line to send, and its end.
fn browserless(f: &Fake, dir: &tempfile::TempDir) -> (String, mpsc::Sender<String>, Ended) {
    let store = f.store(dir);
    let (tx, rx) = mpsc::channel();
    let (url_tx, url_rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut out = Vec::new();
        let got = sign_in_at(&store, &l, &rx, &mut out, |url| url_tx.send(url.to_owned()).is_err(), &AtomicBool::new(false));
        (got, String::from_utf8(out).unwrap())
    });
    (url_rx.recv().unwrap(), tx, t)
}

#[test]
fn a_sign_in_without_plan_consent_is_kept_but_shows_a_notice() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let (paste, input) = mpsc::channel();
    let stop = AtomicBool::new(false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let error = interactive_at(&store, &listener, &input, &stop, false, |event| {
        if let SignInEvent::Address { url, .. } = event {
            let query = params(url.split_once('?').unwrap().1);
            let (state, nonce, redirect) = (pair(&query, "state").unwrap(), pair(&query, "nonce").unwrap(), pair(&query, "redirect_uri").unwrap());
            let mut body = granted("fixture-access", "fixture-refresh");
            body["scope"] = "openid".into();
            body["id_token"] = id_token(&f.url, nonce).into();
            f.answer_token(200, body);
            paste.send(format!("{redirect}?code=fixture-code&state={state}&client_id={CLIENT}")).unwrap();
        }
    })
    .unwrap_err();
    let ErrorText::Notice(notice) = error else { panic!("expected a plan consent notice") };
    assert_eq!((notice.title, notice.action), ("ChatGPT plan use is not enabled in Collab", Some(Action::SignInAgain)));
    let kept = store.read().unwrap().unwrap();
    assert!(kept.access_token.is_some());
    assert_eq!(kept.scopes, ["openid"]);
}

#[test]
fn with_no_browser_a_pasted_address_alone_signs_in() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let attempt = |access, scope, wrap: &dyn Fn(&str) -> String| {
        let (url, paste, t) = browserless(&f, &dir);
        let q = params(url.split_once('?').unwrap().1);
        let (state, nonce, redirect) = (pair(&q, "state").unwrap(), pair(&q, "nonce").unwrap(), pair(&q, "redirect_uri").unwrap());
        let mut g = granted(access, "rt-1");
        g["scope"] = scope;
        g["id_token"] = id_token(&f.url, nonce).into();
        f.answer_token(200, g);
        paste.send(wrap(&format!("{redirect}?code=C1&state={state}&client_id={CLIENT}"))).unwrap();
        let (got, out) = t.join().unwrap();
        for step in ["Continue with ChatGPT", "No browser can be opened here", &url, "does not open. This is expected.", "address bar, paste it here"] {
            assert!(out.contains(step), "{step}: {out}");
        }
        assert_eq!(f.store(&dir).read().unwrap().unwrap().access_token.as_deref(), Some(access));
        got.unwrap()
    };
    let denied = attempt("at-1", json!("openid offline_access"), &str::to_owned);
    assert!(denied.contains("the plan's use was not allowed") && !denied.contains("You're using your ChatGPT plan"), "{denied}");
    assert_eq!(
        attempt("at-2", json!(SCOPE), &str::to_owned),
        format!(
            "You're using your ChatGPT plan. Eligible requests in collab use your plan. ChatGPT manages this usage separately from collab. Manage ChatGPT usage: {}.\nSigned in as a@example.com.",
            crate::harness::openai::MANAGE_USAGE
        )
    );
    let variants: [fn(&str) -> String; 6] = [
        |s| s.replacen("http://", "https://", 1),
        |s| s.replacen("/auth/callback?", "/auth/callback/?", 1),
        |s| format!("\"{s}\""),
        |s| format!("<{s}>"),
        |s| format!("\r\n{s}\r\n"),
        |s| format!("\x1b[200~{s}\x1b[201~"),
    ];
    for variant in variants {
        assert_eq!(attempt("at-3", json!(SCOPE), &variant), "Signed in as a@example.com: OpenAI members use your ChatGPT plan.");
    }
}

#[test]
fn the_fallback_listener_uses_the_same_redirect_in_both_requests() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let l = listener(port).unwrap();
    let addr = l.local_addr().unwrap();
    assert_ne!(addr.port(), port);
    let store = f.store(&dir);
    let (_tx, rx) = mpsc::channel();
    let (tx, url) = mpsc::channel();
    let t = std::thread::spawn(move || {
        sign_in_with(&store, &l, &rx, &AtomicBool::new(false), |event| {
            if let SignInEvent::Address { url, port } = event {
                assert_eq!(port, addr.port());
                tx.send(url.to_owned()).unwrap();
            }
            Ok(())
        })
    });
    let url = url.recv_timeout(Duration::from_secs(5)).unwrap();
    let q = params(url.split_once('?').unwrap().1);
    let redirect = format!("http://{addr}{CALLBACK}");
    assert_eq!(pair(&q, "redirect_uri"), Some(redirect.as_str()));
    let mut g = granted("at-1", "rt-1");
    g["id_token"] = id_token(&f.url, pair(&q, "nonce").unwrap()).into();
    f.answer_token(200, g);
    let target = format!("{CALLBACK}?code=SECRET-CODE&state={}&client_id={CLIENT}", pair(&q, "state").unwrap());
    let page = get(addr, &target);
    assert!(page.starts_with("HTTP/1.1 200") && !page.contains("SECRET-CODE"));
    let (said, allowed) = t.join().unwrap().unwrap();
    assert!(allowed && !said.contains("SECRET-CODE") && !said.contains("at-1"));
    let log = f.log.lock().unwrap();
    let token = params(&log[0].1);
    assert_eq!(pair(&token, "redirect_uri"), Some(redirect.as_str()));
}

#[test]
fn with_no_browser_a_pasted_address_of_another_attempt_is_refused() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (tx, rx) = mpsc::channel();
    let stop = AtomicBool::new(false);
    let mut rejected = false;
    let err = sign_in_with(&store, &l, &rx, &stop, |event| {
        match event {
            SignInEvent::Address { port, .. } => tx.send(format!("http://127.0.0.1:{port}/auth/callback?code=C1&state=old&client_id={CLIENT}")).unwrap(),
            SignInEvent::InvalidAddress(why) => {
                assert_eq!(why, BadAddress::Attempt);
                rejected = true;
                stop.store(true, Ordering::Relaxed);
            }
            SignInEvent::DesktopListens(_) => panic!("no Desktop asked"),
        }
        Ok(())
    })
    .unwrap_err();
    assert!(rejected);
    assert_eq!(err.as_str(), "stopped");
    assert!(f.log.lock().unwrap().is_empty());
    // the host's ID alone is kept, for the next attempt
    let left = f.store(&dir).read().unwrap().unwrap();
    assert!(left.host_id.starts_with("urn:uuid:") && left.access_token.is_none() && left.client_id.is_none());
}

#[test]
fn with_a_browser_the_steps_are_still_there_for_another_machine() {
    let s = steps("https://x/authorize?a=1", 1455, true);
    assert!(s.starts_with("Continue with ChatGPT. A browser opened the sign-in page."), "{s}");
    assert!(s.contains("paste it here") && !s.contains("ssh"), "one way is shown: {s}");
}

#[test]
fn the_listener_ends_at_its_time_and_on_stop() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (_tx, rx) = mpsc::channel::<String>();
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let a = begin(&f.store(&dir), &Record::default(), l.local_addr().unwrap().port()).unwrap();
    let err = wait(&l, &rx, Instant::now() + Duration::from_millis(150), &AtomicBool::new(false), &waiting(&a), |_| Ok(())).unwrap_err();
    assert!(err.contains("10 minutes"), "{err}");
    let t = Instant::now();
    let err = wait(&l, &rx, Instant::now() + Duration::from_secs(10), &AtomicBool::new(true), &waiting(&a), |_| Ok(())).unwrap_err();
    assert_eq!(err, http::Error::Stopped.to_string());
    assert!(t.elapsed() < Duration::from_millis(500));
}

/// `rec` kept in a new home on `f`, and the sign-in read from it.
fn kept(f: &Fake, rec: &Record) -> (tempfile::TempDir, Signed) {
    let dir = tempfile::tempdir().unwrap();
    f.store(&dir).write(rec).unwrap();
    let s = Signed::at(f.store(&dir)).unwrap();
    (dir, s)
}

#[test]
fn quota_follows_the_account_and_sign_in_not_a_late_response() {
    use crate::harness::openai::{USAGE_LIMIT, low, observe};
    use crate::runtime::member::Limit;
    const URL: &str = "https://example.invalid/plan-quota";
    let f = Fake::start();
    let old = Record { signed_in_at: Some("2026-12-21T14:00:00.000000001Z".into()), ..signed(now() + 3600) };
    let (dir, sent) = kept(&f, &old);
    let view = || Signed::at(f.store(&dir)).unwrap();
    let windows = |used| [Limit { name: "five_hour".into(), used, resets: 0, status: String::new() }];
    observe(URL, &sent, None, &windows(0.9));
    assert!(low(URL, &view()));

    // Another member on the same sign-in sees the observation after a refresh.
    f.store(&dir).write(&Record { access_token: Some("refreshed".into()), ..old.clone() }).unwrap();
    assert!(low(URL, &view()));
    // Even the same generation text does not identify a different account.
    f.store(&dir).write(&Record { subject: Some("user-2".into()), ..old.clone() }).unwrap();
    assert!(!low(URL, &view()));

    f.store(&dir).write(&Record { signed_in_at: Some("2026-12-21T14:00:00.000000002Z".into()), ..old }).unwrap();
    let current = view();
    assert!(!low(URL, &current));
    observe(URL, &current, None, &windows(0.3));
    observe(URL, &sent, Some(USAGE_LIMIT), &windows(1.0));
    assert!(low(URL, &sent));
    assert!(!low(URL, &current));
    observe(URL, &current, None, &windows(0.8));
    assert!(low(URL, &view()));
    observe(URL, &sent, None, &windows(0.0));
    assert!(low(URL, &view()), "a late reply cannot reset the new sign-in's windows");
}

#[test]
fn a_due_token_is_refreshed_and_its_rotation_kept_together() {
    let f = Fake::start();
    let old = Record { signed_in_at: Some("2026-12-21T14:00:00Z".into()), ..signed(now() + 60) };
    let (dir, mut s) = kept(&f, &old);
    f.answer_token(200, granted("at-2", "rt-2"));
    let stop = AtomicBool::new(false);
    assert_eq!(s.access(&stop).unwrap(), "at-2");
    let sent = f.sent(TOKEN);
    for (k, v) in [("grant_type", "refresh_token"), ("client_id", CLIENT), ("refresh_token", "rt-1"), ("resource", "https://api.openai.com/v1")] {
        assert_eq!(pair(&sent[0], k), Some(v), "{k}");
    }
    assert_eq!(pair(&sent[0], "scope"), None, "the grant is kept as it is");
    let on_disk = f.store(&dir).read().unwrap().unwrap();
    assert_eq!((on_disk.access_token.as_deref(), on_disk.refresh_token.as_deref()), (Some("at-2"), Some("rt-2")));
    assert_eq!(on_disk.signed_in_at, old.signed_in_at);
    // fresh now: no second request
    assert_eq!(s.access(&stop).unwrap(), "at-2");
    assert_eq!(f.sent(TOKEN).len(), 1);
}

#[test]
fn no_refresh_before_earliest_refresh_at() {
    let f = Fake::start();
    let mut rec = signed(now() + 60);
    rec.earliest_refresh_at = Some(now() + 30);
    let (_dir, mut s) = kept(&f, &rec);
    let stop = AtomicBool::new(false);
    assert_eq!(s.access(&stop).unwrap(), "at-1");
    assert!(!s.refused("at-1", &stop).unwrap());
    assert!(f.sent(TOKEN).is_empty());
}

#[test]
fn a_second_process_waits_for_the_lock_and_takes_the_first_one_s_token() {
    let f = Fake::start();
    let (dir, mut s) = kept(&f, &signed(now() + 60));
    let store = f.store(&dir);
    // the first process: it holds the lock while its refresh is out
    let held = store.lock(&AtomicBool::new(false)).unwrap();
    let t = std::thread::spawn(move || s.access(&AtomicBool::new(false)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!t.is_finished(), "the second process waits");
    let mut theirs = signed(now() + 3600);
    theirs.access_token = Some("at-theirs".into());
    theirs.refresh_token = Some("rt-theirs".into());
    store.write(&theirs).unwrap();
    drop(held);
    assert_eq!(t.join().unwrap().unwrap(), "at-theirs");
    assert!(f.sent(TOKEN).is_empty(), "the rotated refresh token is not spent twice");
}

#[test]
fn stop_ends_a_wait_for_the_lock() {
    let f = Fake::start();
    let (dir, mut s) = kept(&f, &signed(now() + 60));
    let _held = f.store(&dir).lock(&AtomicBool::new(false)).unwrap();
    let t = Instant::now();
    assert_eq!(s.access(&AtomicBool::new(true)).unwrap_err(), Failure::Other(http::Error::Stopped.to_string().into()));
    assert!(t.elapsed() < Duration::from_millis(500));
    assert!(f.log.lock().unwrap().is_empty());
}

#[test]
fn a_refused_token_is_refreshed_once_or_another_s_newer_one_taken() {
    let f = Fake::start();
    let (dir, mut s) = kept(&f, &signed(now() + 3600));
    f.answer_token(200, granted("at-2", "rt-2"));
    let stop = AtomicBool::new(false);
    assert!(s.refused("at-1", &stop).unwrap());
    assert_eq!(s.access(&stop).unwrap(), "at-2");
    // another process refreshed since: its token, with no request
    let mut theirs = signed(now() + 3600);
    theirs.access_token = Some("at-3".into());
    f.store(&dir).write(&theirs).unwrap();
    assert!(s.refused("at-2", &stop).unwrap());
    assert_eq!(s.access(&stop).unwrap(), "at-3");
    assert_eq!(f.sent(TOKEN).len(), 1);
}

#[test]
fn a_terminal_refresh_error_signs_out_and_a_passing_one_keeps_the_sign_in() {
    let f = Fake::start();
    let stop = AtomicBool::new(false);
    for (status, code, ends) in [
        (400, "refresh_token_reused", true),
        (400, "invalid_grant", true),
        (400, "invalid_refresh_token", true),
        (401, "token_expired", true),
        (401, "refresh_token_expired", true),
        (401, "refresh_token_invalidated", true),
        (401, "invalid_client", false),
        (503, "temporarily_unavailable", false),
        (503, "invalid_grant", false),
    ] {
        let (dir, mut s) = kept(&f, &signed(now() + 60));
        f.answer_token(status, json!({"error": {"code": code, "message": "rt-1 was sent"}}));
        let err = s.access(&stop).unwrap_err();
        assert_eq!(matches!(&err, Failure::SignIn(_)), ends, "{code}: {err:?}");
        // the window says it ended, not that none is kept
        if ends {
            assert_eq!(err.need(), crate::runtime::member::sign_in::Need::Ended, "{code}");
        }
        let err = String::from(err);
        assert!(err.contains(code) && !err.contains("rt-1"), "{code}: {err}");
        let on_disk = f.store(&dir).read().unwrap().unwrap();
        assert_eq!(on_disk.refresh_token.is_none(), ends, "{code}");
        // no sign-out of the person's: its members open the window
        assert!(on_disk.signed_out_at.is_none(), "{code}");
        assert_eq!(err.contains("Your saved sign-in no longer works"), ends, "{code}: {err}");
        assert_eq!(err.contains("sign out of ChatGPT in Collab to use an API key"), ends, "{code}: {err}");
        assert_eq!(on_disk.client_id.as_deref(), Some(CLIENT), "the client is kept for the next sign-in");
        if ends {
            assert_eq!(Signed::at(f.store(&dir)).err(), Some(missing()));
            assert_eq!(missing().need(), crate::runtime::member::sign_in::Need::Missing);
        }
    }
}

#[test]
fn refresh_does_not_show_an_unrecognized_error_code_or_account_fields() {
    let f = Fake::start();
    let (_dir, mut login) = kept(&f, &signed(now() + 60));
    f.answer_token(400, json!({"error":"account_marker","error_description":"a@example.com at-1 rt-1"}));
    let err = login.access(&AtomicBool::new(false)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OpenAI could not renew your sign-in. Your sign-in is still saved. Try again in a moment. (sign-in, HTTP 400, unrecognized code)"
    );
}

#[test]
fn synthetic_refresh_refusals_say_why_and_keep_the_saved_sign_in() {
    let f = Fake::start();
    let retry = "OpenAI could not renew your sign-in. Your sign-in is still saved. Try again in a moment.";
    for (id, status, body, text) in [
        ("refresh-retry", 503, json!({"error":"temporarily_unavailable"}), format!("{retry} (sign-in, HTTP 503, temporarily_unavailable)")),
        ("refresh-format", 200, json!({"access_token":22}), format!("{retry} (sign-in, HTTP 200, token_response_format)")),
        (
            "refresh-client",
            401,
            json!({"error":"invalid_client"}),
            "OpenAI refused Collab's sign-in client. Your sign-in is still saved. Update Collab, then try again. (sign-in, HTTP 401, invalid_client)".into(),
        ),
    ] {
        let (dir, mut login) = kept(&f, &signed(now() + 60));
        let before = f.store(&dir).read().unwrap().unwrap();
        f.answer_token(status, body);
        let err = super::super::models::refresh_in(dir.path(), &f.url, &mut login, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.as_str(), text, "{id}");
        assert!(matches!(err, ErrorText::Notice(notice) if notice.action == Some(Action::TryAgain)), "{id}");
        assert_eq!(f.store(&dir).read().unwrap().unwrap(), before, "{id}");
    }
    assert_eq!(f.sent(TOKEN).len(), 3, "one exchange per failure");
}

#[test]
fn logout_after_a_permanent_refresh_rejection_explicitly_allows_api_use() {
    use super::super::auth::{Credential, credential_in};

    let f = Fake::start();
    let (dir, mut login) = kept(&f, &signed(now() + 60));
    let stop = AtomicBool::new(false);
    f.answer_token(400, json!({"error":"invalid_grant"}));
    assert!(matches!(login.access(&stop), Err(Failure::SignIn(_))));
    drop(login);
    let choose = || credential_in(dir.path(), Signed::before_api_at(f.store(&dir)), || Ok("fake-api-key".into()));
    let Err(Failure::SignIn(err)) = choose() else { panic!("reloading the record must not switch to billed use") };
    assert_eq!(err.as_str(), "Your saved sign-in no longer works. Sign in with ChatGPT again, or sign out of ChatGPT in Collab to use an API key. (sign-in)");
    let store = f.store(&dir);
    assert!(store.read().unwrap().unwrap().refresh_token.is_none());
    assert_eq!(sign_out_at(&store, &stop, Duration::ZERO).unwrap(), "The ChatGPT sign-in had already ended. Signed out here.");
    assert!(store.read().unwrap().unwrap().signed_out_at.is_some());
    assert!(matches!(choose(), Ok(Credential::Api { .. })));
    assert!(f.sent(REVOKE).is_empty());
    assert_eq!(sign_out_at(&store, &stop, Duration::ZERO).unwrap(), "Not signed in.");
}

#[test]
fn a_refresh_the_network_cuts_keeps_the_sign_in() {
    // a server that closes each connection without an answer: the network
    // cut, on a port no other test can take while it is held
    let cut = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = cut.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in cut.incoming() {
            drop(s);
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let store = Store { dir: dir.path().to_owned(), issuer: format!("http://127.0.0.1:{port}") };
    store.write(&signed(now() + 60)).unwrap();
    let mut s = Signed::at(Store { dir: dir.path().to_owned(), issuer: store.issuer.clone() }).unwrap();
    let err = s.access(&AtomicBool::new(false)).unwrap_err();
    assert!(matches!(&err, Failure::Other(message) if message.as_str().contains("Your sign-in is still saved")), "{err:?}");
    assert!(store.read().unwrap().unwrap().refresh_token.is_some());
}

#[test]
fn without_the_plan_s_scope_the_sign_in_is_kept_but_sends_nothing() {
    let f = Fake::start();
    let mut rec = signed(now() + 3600);
    rec.scopes.retain(|s| s != DIRECT);
    let (_dir, mut s) = kept(&f, &rec);
    let err = String::from(s.access(&AtomicBool::new(false)).unwrap_err());
    assert!(err.contains("ChatGPT plan use is not enabled in Collab"), "{err}");
}

#[test]
fn a_new_sign_in_without_the_plan_s_scope_keeps_none_of_the_old_one() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    f.store(&dir).write(&signed(now() + 3600)).unwrap();
    // the plan's models go with the scope
    let listed = dir.path().join(crate::harness::openai::models::FILE);
    std::fs::write(&listed, "[]").unwrap();
    let (url, paste, t) = browserless(&f, &dir);
    let q = params(url.split_once('?').unwrap().1);
    let (state, nonce) = (pair(&q, "state").unwrap(), pair(&q, "nonce").unwrap());
    let redirect = pair(&q, "redirect_uri").unwrap();
    let mut g = granted("at-2", "rt-2");
    g.as_object_mut().unwrap().remove("scope");
    g["id_token"] = id_token(&f.url, nonce).into();
    f.answer_token(200, g);
    paste.send(format!("{redirect}?code=C2&state={state}")).unwrap();
    let (got, out) = t.join().unwrap();
    assert!(got.unwrap().contains("was not allowed"));
    assert!(out.contains("login_hint") && !out.contains("id_token_hint"), "a signed-in account's address has no ID token: {out}");
    let on_disk = f.store(&dir).read().unwrap().unwrap();
    assert_eq!((on_disk.access_token.as_deref(), on_disk.scopes.len()), (Some("at-2"), 0));
    assert!(!listed.exists());
    let err = String::from(Signed::at(f.store(&dir)).unwrap().access(&AtomicBool::new(false)).unwrap_err());
    assert!(err.contains("ChatGPT plan use is not enabled in Collab"), "{err}");
}

#[test]
fn a_refresh_that_narrows_the_scope_returns_no_token() {
    let f = Fake::start();
    let (_dir, mut s) = kept(&f, &signed(now() + 60));
    let mut g = granted("at-2", "rt-2");
    g["scope"] = "openid offline_access".into();
    f.answer_token(200, g);
    let err = String::from(s.access(&AtomicBool::new(false)).unwrap_err());
    assert!(err.contains("ChatGPT plan use is not enabled in Collab"), "{err}");
    assert_eq!(f.sent(TOKEN).len(), 1);
}

#[test]
fn a_sign_in_kept_for_one_server_is_never_sent_to_another() {
    let (a, b) = (Fake::start(), Fake::start());
    let (dir, _) = kept(&a, &signed(now() + 60));
    let stop = AtomicBool::new(false);
    let err = String::from(Signed::at(b.store(&dir)).err().unwrap());
    assert!(err.contains("another authorization server"), "{err}");
    let err = sign_out_at(&b.store(&dir), &stop, Duration::ZERO).unwrap_err();
    assert!(err.contains("another authorization server"), "{err}");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (_tx, rx) = mpsc::channel();
    let err = sign_in_at(&b.store(&dir), &l, &rx, &mut Vec::new(), |_| panic!("no attempt"), &stop).unwrap_err();
    assert!(err.contains("another authorization server"), "{err}");
    assert!(b.log.lock().unwrap().is_empty(), "the second server has no request");
    assert_eq!(a.store(&dir).read().unwrap().unwrap().refresh_token.as_deref(), Some("rt-1"));
}

#[test]
fn the_first_completed_registration_keeps_its_account_and_tokens() {
    let f = Fake::start();
    let dir = tempfile::tempdir().unwrap();
    let store = f.store(&dir);
    store.write(&Record { host_id: "initial-host".into(), ..Record::default() }).unwrap();
    let first = store.read().unwrap().unwrap();
    let second = store.read().unwrap().unwrap();
    let (a, b) = (begin(&store, &first, 1).unwrap(), begin(&store, &second, 2).unwrap());
    let stop = AtomicBool::new(false);
    let mut g = granted("at-1", "rt-1");
    g["id_token"] = id_token(&f.url, &a.nonce).into();
    f.answer_token(200, g);
    let kept = finish(&store, first, &a, &format!("code=C1&state={}&client_id={CLIENT}", a.state), &stop).unwrap();
    let mut g = granted("second-at", "second-rt");
    let mut who = claims(&f.url, &b.nonce);
    who["sub"] = "second-subject".into();
    who["email"] = "second@example.test".into();
    who["aud"] = "second-client".into();
    g["id_token"] = jwt(json!({"alg":"RS256","kid":"k1"}), who).into();
    f.answer_token(200, g);
    let Err(err) = finish(&store, second, &b, &format!("code=C2&state={}&client_id=second-client", b.state), &stop) else {
        panic!("second sign-in overwrote first");
    };
    assert_eq!(err.as_str(), "Another sign-in finished first. collab kept that sign-in.");
    assert!(store.read().unwrap().unwrap() == kept);
}

#[test]
fn a_stopped_revoke_keeps_the_sign_in_and_the_next_logout_retries() {
    let f = Fake::start();
    let (dir, _) = kept(&f, &signed(now() + 3600));
    let store = f.store(&dir);
    let before = store.read().unwrap().unwrap();
    let stop = AtomicBool::new(true);
    let err = sign_out_at(&store, &stop, Duration::ZERO).err();
    assert!(f.sent(REVOKE).is_empty());
    assert!(store.read().unwrap().unwrap() == before, "stop before revoke must not erase the local sign-in");
    assert_eq!(err.as_deref(), Some("Sign-out stopped. Nothing changed."));

    stop.store(false, Ordering::Relaxed);
    f.answer_revoke(200);
    f.answer_revoke(200);
    let pending = f.revoke.lock().unwrap();
    let (tx, rx) = mpsc::channel();
    let observed = std::thread::scope(|scope| {
        scope.spawn(|| tx.send(sign_out_at(&store, &stop, Duration::ZERO)).unwrap());
        let until = Instant::now() + Duration::from_secs(3);
        while f.sent(REVOKE).is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let sent = f.sent(REVOKE).len();
        stop.store(true, Ordering::Relaxed);
        let result = rx.recv_timeout(Duration::from_secs(2));
        drop(pending);
        assert_eq!(sent, 1, "the server must see the request before stop");
        result
    });
    let err = observed.expect("stop must return before the server answers").unwrap_err();
    assert_eq!(err, "Sign-out stopped. The server's answer is unknown. You are still signed in here. Run `collab logout openai --chatgpt` again.");
    assert!(store.read().unwrap().unwrap() == before);
    stop.store(false, Ordering::Relaxed);
    assert_eq!(sign_out_at(&store, &stop, Duration::ZERO).unwrap(), "Signed out.");
    let requests = f.sent(REVOKE);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    assert!(store.read().unwrap().unwrap().access_token.is_none());
}

#[test]
fn sign_out_waits_for_a_refresh_and_revokes_its_new_token() {
    let f = Fake::start();
    let (dir, _) = kept(&f, &signed(now() + 3600));
    let store = f.store(&dir);
    let held = store.lock(&AtomicBool::new(false)).unwrap();
    // stopped while it waits: nothing revoked, nothing removed
    let t = Instant::now();
    assert_eq!(sign_out_at(&store, &AtomicBool::new(true), Duration::ZERO).unwrap_err(), "Sign-out stopped. Nothing changed.");
    assert!(t.elapsed() < Duration::from_millis(500));

    f.answer_revoke(200);
    let theirs = f.store(&dir);
    let t = std::thread::spawn(move || sign_out_at(&theirs, &AtomicBool::new(false), Duration::ZERO));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!t.is_finished() && f.sent(REVOKE).is_empty(), "sign-out waits for the refresh");
    let mut rotated = signed(now() + 3600);
    rotated.refresh_token = Some("rt-2".into());
    store.write(&rotated).unwrap();
    drop(held);
    assert_eq!(t.join().unwrap().unwrap(), "Signed out.");
    assert_eq!(pair(&f.sent(REVOKE)[0], "token"), Some("rt-2"));
    assert!(store.read().unwrap().unwrap().refresh_token.is_none());
}

#[test]
fn sign_out_of_a_grant_with_no_refresh_token_revokes_its_access_token() {
    let f = Fake::start();
    let mut rec = signed(now() + 3600);
    rec.refresh_token = None;
    let (dir, _) = kept(&f, &rec);
    f.answer_revoke(200);
    assert_eq!(sign_out_at(&f.store(&dir), &AtomicBool::new(false), Duration::ZERO).unwrap(), "Signed out.");
    let sent = f.sent(REVOKE);
    assert_eq!((pair(&sent[0], "token"), pair(&sent[0], "token_type_hint")), (Some("at-1"), Some("access_token")));
    assert_eq!(Signed::at(f.store(&dir)).err(), Some(missing()));
    assert_eq!(f.store(&dir).read().unwrap().unwrap().client_id.as_deref(), Some(CLIENT));
}

#[test]
fn sign_out_revokes_then_forgets_the_tokens_and_keeps_the_client() {
    let f = Fake::start();
    let (dir, _) = kept(&f, &signed(now() + 3600));
    let store = f.store(&dir);
    let stop = AtomicBool::new(false);
    // the plan's models, listed at the sign-in, go with it
    let listed = dir.path().join(crate::harness::openai::models::FILE);
    std::fs::write(&listed, "[]").unwrap();
    f.answer_revoke(503);
    f.answer_revoke(200);
    assert_eq!(sign_out_at(&store, &stop, Duration::ZERO).unwrap(), "Signed out.");
    assert!(!listed.exists());
    let sent = f.sent(REVOKE);
    assert_eq!(sent.len(), 2, "a 5xx is tried again");
    for (k, v) in [("token", "rt-1"), ("token_type_hint", "refresh_token"), ("client_id", CLIENT)] {
        assert_eq!(pair(&sent[1], k), Some(v), "{k}");
    }
    let left = store.read().unwrap().unwrap();
    assert!(left.access_token.is_none() && left.refresh_token.is_none() && left.scopes.is_empty());
    assert_eq!((left.host_id.as_str(), left.client_id.as_deref(), left.email.as_deref()), ("urn:uuid:h", Some(CLIENT), Some("a@example.com")));
    // the person's sign-out, kept so: their members wait
    assert!(left.signed_out_at.is_some());
    assert_eq!(sign_out_at(&store, &stop, Duration::ZERO).unwrap(), "Not signed in.");

    // not confirmed: the tokens go anyway, and the person is told where to look
    let (dir, _) = kept(&f, &signed(now() + 3600));
    f.answer_revoke(400);
    assert!(sign_out_at(&f.store(&dir), &stop, Duration::ZERO).unwrap().contains("ChatGPT's settings"));
    assert!(f.store(&dir).read().unwrap().unwrap().refresh_token.is_none());
}

/// A models service that answers one GET with `status` once `go` says so.
fn models_later(status: u16) -> (String, mpsc::Sender<()>) {
    let (url, go, _) = models_observed(status);
    (url, go)
}

fn models_observed(status: u16) -> (String, mpsc::Sender<()>, mpsc::Receiver<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let (go, wait) = mpsc::channel();
    let (seen, read) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /v1/models "));
        line.clear();
        while r.read_line(&mut line).unwrap() > 2 {
            line.clear();
        }
        let _ = seen.send(());
        let _ = wait.recv();
        let body = r#"{"models":[{"slug":"gpt-x","display_name":"X","visibility":"list"}]}"#;
        let _ = write!(s, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    });
    (url, go, read)
}

#[test]
fn cancel_during_the_models_get_is_not_a_successful_sign_in() {
    use crate::harness::openai::models::refresh_in;
    let f = Fake::start();
    let (dir, mut signed) = kept(&f, &signed(now() + 3600));
    let store = f.store(&dir);
    let stop = AtomicBool::new(false);
    let (url, reply, seen) = models_observed(200);
    let got = std::thread::scope(|scope| {
        let t = scope.spawn(|| list_models_with(&store, &stop, || refresh_in(dir.path(), &url, &mut signed, &stop)));
        seen.recv_timeout(Duration::from_secs(3)).unwrap();
        stop.store(true, Ordering::Relaxed);
        let got = t.join().unwrap();
        let _ = reply.send(());
        got
    });
    assert_eq!(got.unwrap_err(), http::Error::Stopped.to_string());
    assert!(store.read().unwrap().unwrap().access_token.is_some());
}

/// Windows gives the whole address to the URL handler as one argument:
/// cmd.exe would end it at the first `&`.
#[cfg(windows)]
#[test]
fn windows_opens_the_whole_sign_in_address() {
    let url = "https://auth.example.test/authorize?client_id=a&state=b&code_challenge=c";
    let cmd = opener(url, true).unwrap();
    assert_eq!(cmd.get_program(), "rundll32.exe");
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["url.dll,FileProtocolHandler", url]);
}

#[cfg(unix)]
#[test]
fn stop_kills_a_waiting_browser_launcher() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("started");
    let mut command = Command::new("sh");
    command.args(["-c", "printf ready > \"$1\"; exec sleep 30", "sh"]).arg(&marker);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let t = scope.spawn(|| open_with(&mut command, &stop, Duration::from_secs(10)));
        let until = Instant::now() + Duration::from_secs(3);
        while !marker.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::Relaxed);
        let at = Instant::now();
        assert!(!t.join().unwrap());
        assert!(marker.exists() && at.elapsed() < Duration::from_secs(2));
    });
}

/// A new sign-in of the same person keeps the list kept before until one
/// is listed again, a failed listing too; another person's
/// sign-in removes it.
#[test]
fn a_sign_in_keeps_the_list_of_the_same_person_only() {
    use crate::harness::openai::models::{FILE, refresh_in};
    let f = Fake::start();
    let (dir, mut s) = kept(&f, &signed(now() + 3600));
    let listed = dir.path().join(FILE);
    std::fs::write(&listed, "[]").unwrap();
    f.store(&dir).write(&Record { access_token: Some("at-2".into()), refresh_token: Some("rt-2".into()), ..signed(now() + 3600) }).unwrap();
    let (url, go) = models_later(503);
    go.send(()).unwrap();
    assert!(refresh_in(dir.path(), &url, &mut s, &AtomicBool::new(false)).unwrap_err().as_str().contains("HTTP 503"));
    assert_eq!(std::fs::read_to_string(&listed).unwrap(), "[]");
    f.store(&dir).write(&Record { subject: Some("user-2".into()), ..signed(now() + 3600) }).unwrap();
    assert!(!listed.exists());
}

/// The plan's models are kept only while the sign-in they were
/// listed with stays: one signed out, or another person's, while the
/// answer is on its way keeps none.
#[test]
fn a_models_list_outlived_by_its_sign_in_is_not_kept() {
    use crate::harness::openai::models::{FILE, refresh_in};
    let f = Fake::start();
    let stop = AtomicBool::new(false);
    for end in ["signed out", "another person", "stays"] {
        let (dir, mut s) = kept(&f, &signed(now() + 3600));
        let (url, go) = models_later(200);
        let home = dir.path().to_owned();
        let t = std::thread::spawn(move || refresh_in(&home, &url, &mut s, &AtomicBool::new(false)));
        match end {
            "signed out" => {
                f.answer_revoke(200);
                assert_eq!(sign_out_at(&f.store(&dir), &stop, Duration::ZERO).unwrap(), "Signed out.");
            }
            "another person" => f.store(&dir).write(&Record { subject: Some("user-2".into()), ..signed(now() + 3600) }).unwrap(),
            _ => {}
        }
        go.send(()).unwrap();
        let got = t.join().unwrap();
        let listed = dir.path().join(FILE);
        if end == "stays" {
            assert_eq!(got.unwrap().len(), 1);
            assert!(listed.exists());
        } else {
            assert!(got.unwrap_err().as_str().contains("ended or changed"), "{end}");
            assert!(!listed.exists(), "{end}");
        }
    }
}

#[test]
fn with_no_sign_in_kept_a_member_is_told_to_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let store = || Store { dir: dir.path().to_owned(), issuer: ISSUER.into() };
    assert_eq!(Signed::at(store()).err(), Some(missing()));
    store().write(&Record { host_id: "h".into(), ..Record::default() }).unwrap();
    assert_eq!(Signed::at(store()).err(), Some(missing()));
}

#[test]
fn a_host_id_is_a_random_uuid() {
    let (a, b) = (host_id().unwrap(), host_id().unwrap());
    assert_ne!(a, b);
    let u = a.strip_prefix("urn:uuid:").unwrap();
    assert_eq!(u.len(), 36);
    assert_eq!(&u[14..15], "4");
}

#[test]
fn a_form_round_trips_and_base64url_too() {
    let f = form(&[("a b", "x&y=z/é"), ("c", "")]);
    assert_eq!(f, "a%20b=x%26y%3Dz%2F%C3%A9&c=");
    assert_eq!(params(&f), [("a b".to_owned(), "x&y=z/é".to_owned()), ("c".to_owned(), String::new())]);
    assert_eq!(base64url(&b64(b"\xff\xfe\xfd\x00")).unwrap(), b"\xff\xfe\xfd\x00");
    assert_eq!(base64url("aGk=").unwrap(), b"hi");
    assert!(base64url("a b").is_none());
}
