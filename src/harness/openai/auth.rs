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

//! An OpenAI member's login: a Sign in with ChatGPT
//! token, which its requests carry to the Responses API at api.openai.com.
//! `collab login codex` (oauth.rs) gives the token.

use std::ffi::OsString;
use std::sync::atomic::AtomicBool;

use crate::harness::http;
pub use crate::openai_accounting::Route;

/// The service an OpenAI member's requests go to.
pub const SERVICE: &str = "https://api.openai.com/v1";
/// Why a member has no login, and what to do.
pub const NOT_SIGNED_IN: &str =
    "OpenAI: not signed in. Run `collab login openai` to sign in with ChatGPT or `collab login openai --api-key` to save an API key.";

/// Whether a failed token operation needs a new sign-in, rather than a retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    SignIn(String),
    Other(String),
}

impl Failure {
    /// Why a member that failed so asks the user to sign in.
    pub fn need(&self) -> crate::harness::sign_in::Need {
        use crate::harness::sign_in::Need;
        if matches!(self, Self::SignIn(m) if m == NOT_SIGNED_IN) { Need::Missing } else { Need::Ended }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignIn(message) | Self::Other(message) => f.write_str(message),
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::SignIn(message) | Failure::Other(message) => message,
        }
    }
}

/// A login: the token each request carries.
pub trait Login: Send {
    fn route(&self) -> Route {
        Route::Plan
    }

    /// The API credential selection that created this login, not its key.
    fn api_epoch(&self) -> Option<u64> {
        None
    }

    /// The access token for the next request.
    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure>;
    /// The service refused `token` (HTTP 401): true when a new token is
    /// to be tried, once; false when the member stops.
    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, Failure>;
    /// Runs `write`, what this sign-in keeps beside it, while the sign-in
    /// is still the one this login read: Err when it ended or changed
    /// meanwhile, and nothing written.
    fn keep(&mut self, stop: &AtomicBool, write: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        let _ = stop;
        write()
    }
    /// What names this sign-in, the same over its refreshes: what the
    /// service said of a tool is kept under it. None when
    /// signed out.
    fn sign_in(&self) -> Option<String> {
        Some(String::new())
    }

    /// The credential's quota identity, stable across token refresh.
    fn quota_id(&self) -> Option<super::QuotaId> {
        None
    }
}

/// A token given whole, which no refresh changes.
pub struct Token(pub String);

impl Login for Token {
    fn access(&mut self, _: &AtomicBool) -> Result<String, Failure> {
        Ok(self.0.clone())
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
        Ok(false)
    }

    fn quota_id(&self) -> Option<super::QuotaId> {
        super::QuotaId::of_token(&self.0)
    }
}

/// The login `collab login codex` keeps.
pub fn signed_in() -> Result<Box<dyn Login>, Failure> {
    Ok(Box::new(super::oauth::Signed::load()?))
}

/// The credential for billed API use or for the existing ChatGPT plan.
/// Resolve this at the boundary, not again after a request fails.
pub enum Credential {
    Plan(Box<super::oauth::Signed>),
    Api { key: super::api_key::ApiKey, models: Option<Vec<String>>, from_env: bool },
}

/// Find a credential for the official endpoint. This must not be used on
/// the plan's proxy or test endpoint.
pub fn credential() -> Result<Credential, Failure> {
    credential_in(&super::api_key::home()?, super::oauth::Signed::before_api(), super::api_key::env)
}

pub(super) fn credential_in(
    home: &std::path::Path,
    plan: Result<Option<super::oauth::Signed>, Failure>,
    env: impl FnOnce() -> Result<String, std::env::VarError>,
) -> Result<Credential, Failure> {
    if let Some(plan) = plan? {
        return Ok(Credential::Plan(Box::new(plan)));
    }
    use super::api_key::{ApiKey, Saved};
    match env() {
        Ok(value) => return Ok(Credential::Api { key: ApiKey::parse(value)?, models: None, from_env: true }),
        Err(std::env::VarError::NotUnicode(_)) => return Err("OPENAI_API_KEY is not valid text.".into()),
        Err(std::env::VarError::NotPresent) => (),
    }
    let saved = Saved::read(home)?.ok_or_else(|| Failure::SignIn(NOT_SIGNED_IN.to_owned()))?;
    Ok(Credential::Api { key: saved.key, models: saved.models, from_env: false })
}

/// The plan's loopback proxy and the fake service used in tests.
const URL_VAR: &str = "COLLAB_OPENAI_URL";
const TOKEN_VAR: &str = "COLLAB_OPENAI_TOKEN";

/// A fake service with its token: the members' requests carry that token,
/// so no sign-in is read or needed.
pub(crate) fn token_given() -> bool {
    std::env::var_os(URL_VAR).is_some() && std::env::var_os(TOKEN_VAR).is_some()
}

/// The API key the members may use once the ChatGPT sign-in is gone, by
/// its source's name: None when there is none and they stop. No key is
/// read: a key that is not valid still names its source.
pub(crate) fn key_after_sign_out() -> Option<&'static str> {
    if std::env::var_os(URL_VAR).is_some() {
        return None;
    }
    super::api_key::source()
}

pub(crate) fn api_catalog() -> Option<Vec<String>> {
    if std::env::var_os(URL_VAR).is_some() {
        return None;
    }
    match credential().ok()? {
        Credential::Plan(_) => None,
        Credential::Api { models, .. } => Some(super::models::api_models(models.as_deref()).into_iter().map(|m| m.slug.to_owned()).collect()),
    }
}

/// Where a member's requests go, and the login they carry: SERVICE, or
/// URL_VAR for a test's fake service or the pilot's proxy; the signed-in
/// login, or TOKEN_VAR for a fake service. That url is on this machine
/// only, so the token goes nowhere else.
pub fn login() -> Result<(String, Box<dyn Login>), String> {
    let (url, login) = locate()?;
    Ok((url, login?))
}

/// The service and the result of loading the login, separately: an OpenAI
/// member can start without a login, but never with an invalid service URL.
pub(super) fn locate() -> Result<(String, Loaded), String> {
    let Some(url) = std::env::var_os(URL_VAR) else { return Ok((SERVICE.to_owned(), signed_in())) };
    plan_proxy(url, std::env::var(TOKEN_VAR).ok())
}

fn plan_proxy(url: OsString, token: Option<String>) -> Result<(String, Loaded), String> {
    let url = local(URL_VAR, url.to_str().ok_or_else(|| format!("{URL_VAR} is not UTF-8"))?)?;
    let login = match token {
        Some(token) => Ok(Box::new(Token(token)) as Box<dyn Login>),
        None => signed_in(),
    };
    Ok((url, login))
}

pub(super) type Loaded = Result<Box<dyn Login>, Failure>;

/// The effective API identity for one run. Keep only its fingerprint.
#[derive(Default)]
pub(crate) struct Selection {
    api: Option<([u8; 32], u64)>,
    warned: bool,
    #[cfg(test)]
    pub(crate) test_api: Option<TestApi>,
}

#[cfg(test)]
pub(crate) struct TestApi {
    pub(crate) url: String,
    pub(crate) home: std::path::PathBuf,
    pub(crate) env: Option<String>,
}

pub(crate) const API_NOTICE: &str = "OpenAI charges for API requests that use OPENAI_API_KEY.";

/// Select the endpoint before a request. The plan override is never an API endpoint.
pub(crate) fn effective(hub: Option<&std::sync::Arc<crate::runtime::hub::Hub>>) -> Result<(String, Loaded), String> {
    effective_at(hub, std::env::var_os(URL_VAR).map(|url| (url, std::env::var(TOKEN_VAR).ok())))
}

fn effective_at(hub: Option<&std::sync::Arc<crate::runtime::hub::Hub>>, proxy: Option<(OsString, Option<String>)>) -> Result<(String, Loaded), String> {
    if let Some((url, token)) = proxy {
        if let Some(hub) = hub {
            hub.openai_selection.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear(&hub.api_spend);
        }
        return plan_proxy(url, token);
    }
    if let Some(hub) = hub {
        let mut selected = hub.openai_selection.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(test)]
        let url = selected.test_api.as_ref().map_or(SERVICE, |test| test.url.as_str()).to_owned();
        #[cfg(not(test))]
        let url = SERVICE.to_owned();
        let login = match selected.credential() {
            Ok(Credential::Api { key, from_env, .. }) => {
                let id = key.fingerprint();
                let epoch = selected.api.filter(|(old, _)| *old == id).map(|(_, epoch)| epoch).or_else(|| hub.api_spend.select_api(true));
                selected.api = epoch.map(|epoch| (id, epoch));
                Ok(Box::new(ApiLogin { key, id, epoch, from_env, hub: std::sync::Arc::downgrade(hub) }) as Box<dyn Login>)
            }
            other => {
                selected.clear(&hub.api_spend);
                untracked(other)
            }
        };
        Ok((url, login))
    } else {
        Ok((SERVICE.to_owned(), untracked(credential())))
    }
}

fn untracked(credential: Result<Credential, Failure>) -> Loaded {
    Ok(match credential? {
        Credential::Plan(plan) => Box::new(CurrentPlan(plan)),
        Credential::Api { key, .. } => Box::new(key),
    })
}

pub(super) struct CurrentPlan(pub(super) Box<super::oauth::Signed>);

impl Login for CurrentPlan {
    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        self.current()?;
        self.0.access(stop)
    }

    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, Failure> {
        self.current()?;
        self.0.refused(token, stop)
    }

    fn keep(&mut self, stop: &AtomicBool, write: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        self.0.keep(stop, write)
    }

    fn sign_in(&self) -> Option<String> {
        self.0.sign_in()
    }

    fn quota_id(&self) -> Option<super::QuotaId> {
        self.0.quota_id()
    }
}

impl CurrentPlan {
    fn current(&self) -> Result<(), Failure> {
        if self.0.still_current()? { Ok(()) } else { Err("The OpenAI credential changed. Send the request again.".into()) }
    }
}

impl Selection {
    fn credential(&self) -> Result<Credential, Failure> {
        #[cfg(test)]
        if let Some(test) = &self.test_api {
            return credential_in(&test.home, Ok(None), || test.env.clone().ok_or(std::env::VarError::NotPresent));
        }
        credential()
    }

    fn clear(&mut self, ledger: &super::pricing::Ledger) {
        if self.api.take().is_some() {
            ledger.select_api(false);
        }
    }
}

struct ApiLogin {
    key: super::api_key::ApiKey,
    id: [u8; 32],
    epoch: Option<u64>,
    from_env: bool,
    hub: std::sync::Weak<crate::runtime::hub::Hub>,
}

impl Login for ApiLogin {
    fn route(&self) -> Route {
        Route::Api
    }

    fn api_epoch(&self) -> Option<u64> {
        self.epoch
    }

    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        use std::sync::atomic::Ordering;
        let changed = || Failure::Other("The OpenAI credential changed. Send the request again.".into());
        let stopped = || stop.load(Ordering::Acquire);
        if stopped() {
            return Err("stopped".into());
        }
        let hub = self.hub.upgrade().ok_or_else(changed)?;
        let mut selected = hub.lock_openai_selection(stopped).ok_or("stopped")?;
        if selected.api.map(|(_, epoch)| epoch) != self.epoch
            || !matches!(selected.credential(), Ok(Credential::Api { key, .. }) if key.fingerprint() == self.id)
        {
            return Err(changed());
        }
        let token = self.key.access(stop)?;
        if self.from_env && !selected.warned {
            hub.notice_to("notice", API_NOTICE, None, crate::runtime::hub::About::default()).map_err(|_| "Collab cannot show the OpenAI API charge notice.")?;
            selected.warned = true;
        }
        Ok(token)
    }

    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
        Ok(false)
    }

    fn sign_in(&self) -> Option<String> {
        None
    }
}

/// `url`, environment variable `var`'s, when it is on this machine:
/// 127.0.0.1, ::1 or localhost.
pub(super) fn local(var: &str, url: &str) -> Result<String, String> {
    let url = url.trim_end_matches('/');
    let (_, _, host, _, _) = http::split(url).map_err(|e| format!("{var}: {e}"))?;
    if !matches!(host, "127.0.0.1" | "::1" | "localhost") {
        return Err(format!("{var} goes only to 127.0.0.1, ::1 or localhost, not {host}"));
    }
    Ok(url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_url_is_on_this_machine_only() {
        let local = |url| local(URL_VAR, url);
        assert_eq!(local("http://127.0.0.1:9/v1/").unwrap(), "http://127.0.0.1:9/v1");
        assert_eq!(local("http://[::1]:9/v1").unwrap(), "http://[::1]:9/v1");
        assert_eq!(local("https://localhost/v1").unwrap(), "https://localhost/v1");
        for bad in [
            "https://api.openai.com/v1",
            "http://10.0.0.1/v1",
            "http://localhost:80@evil.example/v1",
            "http://localhost.evil.example/v1",
            "http://127.0.0.1/v1\r\nX: y",
            "ftp://127.0.0.1/v1",
        ] {
            assert!(local(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_local_api_login_accounts_for_requests_and_stops_after_logout() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::Arc;

        use super::super::{api_key, member, turn};
        use crate::harness::{Launch, Turn};
        use crate::runtime::agents::AgentEvent;
        use crate::store::Session;

        let home = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (index, path) in ["GET /v1/models ", "POST /v1/responses ", "POST /v1/responses ", "POST /v1/responses "].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                assert!(first.starts_with(path));
                let headers = reader.by_ref().lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect::<Vec<_>>();
                assert!(headers.iter().any(|line| line == "Authorization: Bearer test-only-key"));
                assert!(!headers.iter().any(|line| line.to_ascii_lowercase().starts_with("session-id:")));
                if let Some(n) = headers.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ")?.parse::<usize>().ok()) {
                    let mut body = vec![0; n];
                    reader.read_exact(&mut body).unwrap();
                    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body["model"], "gpt-5.4");
                }
                let (status, kind, body) = if path.starts_with("GET") {
                    ("200 OK", "application/json", r#"{"data":[{"id":"gpt-5.4"}]}"#.to_owned())
                } else {
                    ("200 OK", "text/event-stream", turn::fake::answer("local answer"))
                };
                let remaining = if index == 3 { 13 } else { 17 };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nx-ratelimit-remaining-requests: {remaining}\r\nx-ratelimit-remaining-tokens: 42000\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let paths = crate::platform::paths::Paths::new(home.path().to_owned(), home.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open(&paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        let stop = AtomicBool::new(false);
        let key = || api_key::ApiKey::parse("test-only-key".into()).unwrap();
        assert_eq!(api_key::check_and_save_at(home.path(), key(), &url, &stop).unwrap(), api_key::Checked::Listed);
        hub.openai_selection.lock().unwrap().test_api = Some(TestApi { url: url.clone(), home: home.path().to_owned(), env: None });
        let (_, login) = effective(Some(&hub)).unwrap();
        let mut login = login.unwrap();
        let epoch = login.api_epoch();
        let (tx, rx) = std::sync::mpsc::channel();
        let launch = Launch {
            name: "ann",
            dir: home.path(),
            paths: &paths,
            model: Some("openai/gpt-5.4"),
            effort: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Test.",
            mode: "",
            edits: false,
            group: None,
            hub: Some(&hub),
        };
        let mut member = member::start(&launch, 0, &tx).unwrap().proc;
        member.send("Test the regular member path.", &Turn { model: None, effort: None, planning: false, suggest: None }).unwrap();
        let mut session = String::new();
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Session(found) => session = found,
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(!is_error, "{error}");
                    break;
                }
                _ => (),
            }
        }
        assert_eq!(effective(Some(&hub)).unwrap().1.unwrap().api_epoch(), epoch);
        let side =
            crate::harness::SideQuestion { session: &session, last_reply: "", active: false, human: "tester", history: &[], question: "Test the side path." };
        let answer = (member::FEATURES.side_chat.unwrap().prepare)(&launch, side).unwrap().run(hub.stop_flag(), &stop).unwrap();
        assert!(matches!(answer, crate::harness::SideAnswer::Text { text, limits, .. } if text == "local answer" && limits.is_empty()));
        assert_eq!(hub.api_spend.limits("ann", "gpt-5.4").unwrap().requests.remaining, Some(17));
        member.compact().unwrap();
        let mut compacted = false;
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap().1 {
                AgentEvent::Compacted { .. } => compacted = true,
                AgentEvent::TurnEnd { is_error, error, .. } => {
                    assert!(compacted && !is_error, "{error}");
                    break;
                }
                _ => (),
            }
        }
        member.kill();
        member.wait();
        let limits = hub.api_spend.limits("ann", "gpt-5.4").unwrap();
        assert_eq!(limits.requests.remaining, Some(13));
        assert_eq!(limits.tokens.remaining, Some(42_000));
        server.join().unwrap();
        assert_eq!(hub.api_spend.group().api.requests, 3);
        assert!(api_key::Saved::remove(home.path()).unwrap());
        assert!(login.access(&stop).is_err());
        assert!(effective(Some(&hub)).unwrap().1.is_err());
        assert!(!hub.api_spend.is_api());
        assert_eq!(hub.api_spend.group().api.requests, 3);

        hub.openai_selection.lock().unwrap().test_api.as_mut().unwrap().env = Some("fake-environment-key".into());
        let mut first = effective(Some(&hub)).unwrap().1.unwrap();
        let mut second = effective(Some(&hub)).unwrap().1.unwrap();
        let mut posts = Vec::new();
        hub.read(|s| s.recent(10, &mut posts)).unwrap();
        assert!(posts.is_empty(), "selecting a key alone must not show the charge notice");
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(first.access(&stop).is_err());
        stop.store(false, std::sync::atomic::Ordering::Release);
        assert!(first.access(&stop).is_ok());
        assert!(second.access(&stop).is_ok());
        hub.read(|s| s.recent(10, &mut posts)).unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].body, API_NOTICE);

        hub.openai_selection.lock().unwrap().test_api.as_mut().unwrap().env = Some("fake-replacement-key".into());
        let mut replacement = effective(Some(&hub)).unwrap().1.unwrap();
        assert_ne!(first.api_epoch(), replacement.api_epoch());
        assert!(second.access(&stop).is_err());
        assert!(replacement.access(&stop).is_ok());
        posts.clear();
        hub.read(|s| s.recent(10, &mut posts)).unwrap();
        assert_eq!(posts.len(), 1, "one charge notice per run, even after a key change");

        let (url, proxy_login) = effective_at(Some(&hub), Some(("http://127.0.0.1:1/v1".into(), Some("fake-plan-proxy-token".into())))).unwrap();
        let mut proxy_login = proxy_login.unwrap();
        assert_eq!(url, "http://127.0.0.1:1/v1");
        assert_eq!(proxy_login.route(), Route::Plan);
        assert_eq!(proxy_login.access(&stop).unwrap(), "fake-plan-proxy-token");
        assert!(!hub.api_spend.is_api());
        assert!(replacement.access(&stop).is_err(), "the old API login must not start a request");
    }

    #[test]
    fn an_api_key_wait_stops_before_access_and_while_the_selection_is_locked() {
        use std::sync::{Arc, atomic::Ordering};
        use std::time::Duration;

        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        let home = tempfile::tempdir().unwrap();
        hub.openai_selection.lock().unwrap().test_api =
            Some(TestApi { url: "http://127.0.0.1:1/v1".into(), home: home.path().to_owned(), env: Some("fake-api-key".into()) });
        let mut login = effective_at(Some(&hub), None).unwrap().1.unwrap();
        let held = hub.openai_selection.lock().unwrap();
        let stop = AtomicBool::new(true);
        assert_eq!(login.access(&stop).unwrap_err(), Failure::Other("stopped".into()));
        stop.store(false, Ordering::Release);
        let (ready, entered) = std::sync::mpsc::channel();
        let (result, done) = std::sync::mpsc::channel();
        let (still_waiting, stopped) = std::thread::scope(|scope| {
            scope.spawn(|| {
                ready.send(()).unwrap();
                result.send(login.access(&stop)).unwrap();
            });
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            let still_waiting = done.recv_timeout(Duration::from_millis(100));
            stop.store(true, Ordering::Release);
            let stopped = done.recv_timeout(Duration::from_secs(2));
            drop(held);
            (still_waiting, stopped)
        });
        assert_eq!(still_waiting, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        assert_eq!(stopped.unwrap().unwrap_err(), Failure::Other("stopped".into()));
        let mut posts = Vec::new();
        hub.read(|s| s.recent(10, &mut posts)).unwrap();
        assert!(posts.is_empty(), "cancelled access must not show an API charge notice");
    }

    /// The user's saved key and OPENAI_API_KEY never reach a test:
    /// a child test process gets a collab home with a marker key and
    /// the marker in its environment, and no credential read sees either.
    #[test]
    fn a_test_never_reads_the_users_api_key() {
        const MARKER: &str = "fake-user-key-marker";
        if std::env::var_os("COLLAB_TEST_USER_KEY").is_some() {
            assert!(matches!(credential(), Err(Failure::Other(m)) if m == "A test sets no collab home."));
            assert!(api_catalog().is_none());
            assert!(super::super::api_key::configured().is_err());
            let home = tempfile::tempdir().unwrap();
            super::super::models::HOME.set(Some(home.path().to_owned()));
            assert!(matches!(credential(), Err(Failure::SignIn(_))));
            assert_eq!(super::super::api_key::configured(), Ok(false));
            // the test's own key is the one a local request carries
            std::fs::write(home.path().join("openai-api-key.json"), r#"{"key":"fake-test-own-key"}"#).unwrap();
            let stop = AtomicBool::new(false);
            let token = untracked(credential()).unwrap().access(&stop).unwrap();
            assert_eq!(token, "fake-test-own-key");
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v1/responses", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                use std::io::{Read, Write};
                let (mut s, _) = listener.accept().unwrap();
                let mut seen = vec![0; 8 << 10];
                let n = s.read(&mut seen).unwrap();
                s.write_all(b"HTTP/1.1 401 No\r\ncontent-length: 0\r\n\r\n").unwrap();
                String::from_utf8_lossy(&seen[..n]).into_owned()
            });
            let bearer = format!("Bearer {token}");
            let _ = http::post(&url, &[("Authorization", &bearer)], b"{}", &[], &stop, std::time::Duration::from_secs(3));
            let seen = server.join().unwrap();
            assert!(seen.contains("Bearer fake-test-own-key") && !seen.contains(MARKER), "{seen}");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("openai-api-key.json"), format!(r#"{{"key":"{MARKER}","models":["fake-model"]}}"#)).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "harness::openai::auth::tests::a_test_never_reads_the_users_api_key", "--nocapture"])
            .env("COLLAB_TEST_USER_KEY", "1")
            .env("COLLAB_HOME", home.path())
            .env("OPENAI_API_KEY", MARKER)
            .env_remove(URL_VAR)
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        assert!(!text.contains(MARKER), "{text}");
    }
}
