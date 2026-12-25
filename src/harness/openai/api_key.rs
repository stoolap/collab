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

//! The OpenAI API key and its model list. Neither changes the plan login.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::auth::{Failure, Login, SERVICE};
use super::models::{LIST_FORMAT, REPORT, refusal_code, unanswered};
use super::oauth;
use super::responses::{QUOTA, RATE};
use crate::harness::notice::{Action, Detail, ErrorText, Notice};
use crate::http;
use crate::settings_paths::OPENAI_API_KEY as FILE;

const MAX_MODELS: usize = 8 << 20;
const IDLE: Duration = Duration::from_secs(30);
pub const ENV: &str = "OPENAI_API_KEY";

#[cfg(test)]
thread_local! {
    /// A test's own OPENAI_API_KEY: the user's never reaches a test.
    pub(crate) static TEST_ENV: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The collab home that keeps the saved key: in a test, its own home from
/// models::HOME, never the user's.
pub(super) fn home() -> Result<std::path::PathBuf, &'static str> {
    #[cfg(test)]
    return super::models::HOME.with_borrow(Clone::clone).ok_or("A test sets no collab home.");
    #[cfg(not(test))]
    crate::platform::paths::collab_home().map_err(|_| "Collab cannot find its credential files.")
}

/// OPENAI_API_KEY: in a test, only the value the test set.
pub(super) fn env() -> Result<String, std::env::VarError> {
    #[cfg(test)]
    return TEST_ENV.with_borrow(Clone::clone).ok_or(std::env::VarError::NotPresent);
    #[cfg(not(test))]
    std::env::var(ENV)
}

/// The API key's source, by name, in credential order: OPENAI_API_KEY, then
/// the saved key. Only presence is checked: no value is read.
pub(crate) fn source() -> Option<&'static str> {
    #[cfg(test)]
    let env = TEST_ENV.with_borrow(Option::is_some);
    #[cfg(not(test))]
    let env = std::env::var_os(ENV).is_some();
    if env {
        return Some(ENV);
    }
    home().ok()?.join(FILE).is_file().then_some("the saved API key")
}

pub(crate) fn changed_at() -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(home().ok()?.join(FILE)).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// A secret. Do not include it in errors or debug output.
#[derive(Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct ApiKey(String);

impl ApiKey {
    pub fn parse(key: String) -> Result<Self, &'static str> {
        let value = key.trim();
        // A bearer value must fit on one header line.
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter a valid OpenAI API key.");
        }
        Ok(Self(if value.len() == key.len() { key } else { value.to_owned() }))
    }

    #[cfg(test)]
    pub fn with_epoch(self, epoch: u64) -> Box<dyn Login> {
        Box::new(SelectedKey(self, epoch))
    }

    pub(super) fn fingerprint(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(self.0.as_bytes()).into()
    }
}

#[cfg(test)]
struct SelectedKey(ApiKey, u64);

#[cfg(test)]
impl Login for SelectedKey {
    fn route(&self) -> super::auth::Route {
        self.0.route()
    }

    fn api_epoch(&self) -> Option<u64> {
        Some(self.1)
    }

    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        self.0.access(stop)
    }

    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, Failure> {
        self.0.refused(token, stop)
    }

    fn sign_in(&self) -> Option<String> {
        None
    }
}

impl TryFrom<String> for ApiKey {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl Login for ApiKey {
    fn route(&self) -> super::auth::Route {
        super::auth::Route::Api
    }

    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        if stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        Ok(self.0.clone())
    }

    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, Failure> {
        Ok(false)
    }

    fn sign_in(&self) -> Option<String> {
        None
    }
}

/// Save the catalog with the key so neither can belong to a previous key.
#[derive(Deserialize, Serialize)]
pub struct Saved {
    pub key: ApiKey,
    /// None when the key does not have permission to list models.
    pub models: Option<Vec<String>>,
}

impl Saved {
    pub(super) fn write(&self, home: &Path) -> Result<(), String> {
        oauth::write_secret(home, FILE, self).map_err(|_| "Collab cannot save the OpenAI API key.".to_owned())
    }

    pub fn read(home: &Path) -> Result<Option<Self>, String> {
        match std::fs::read(home.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| "Collab cannot read the saved OpenAI API key.".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Collab cannot read the saved OpenAI API key.".to_owned()),
        }
    }

    /// Remove the saved key and its catalog. The process environment is unchanged.
    pub fn remove(home: &Path) -> Result<bool, String> {
        match std::fs::remove_file(home.join(FILE)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err("Collab cannot remove the saved OpenAI API key.".to_owned()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    Listed,
    ListDenied,
}

/// Shared by the command and both sign-in front ends. No error includes input.
pub fn save_here(input: String, stop: &AtomicBool) -> Result<String, ErrorText> {
    let key = ApiKey::parse(input)?;
    let checked = check_and_save(&home()?, key, stop)?;
    Ok(match checked {
        Checked::Listed => "OpenAI API key saved.",
        Checked::ListDenied => "OpenAI API key saved. The key cannot list models.",
    }
    .into())
}

pub fn remove_here() -> Result<String, String> {
    let mut note = if Saved::remove(&home()?)? { "Saved OpenAI API key removed." } else { "There is no saved OpenAI API key." }.to_owned();
    if env() != Err(std::env::VarError::NotPresent) {
        note.push_str(" OPENAI_API_KEY is still set in the environment.");
    }
    Ok(note)
}

pub fn configured() -> Result<bool, String> {
    match env() {
        Ok(value) => return ApiKey::parse(value).map(|_| true).map_err(str::to_owned),
        Err(std::env::VarError::NotUnicode(_)) => return Err("OPENAI_API_KEY is not valid text.".into()),
        Err(std::env::VarError::NotPresent) => (),
    }
    Ok(Saved::read(&home()?)?.is_some())
}

/// Test the key once before replacing the saved credential. Send a real
/// key only to the official endpoint, never to the plan's local proxy.
pub fn check_and_save(home: &Path, key: ApiKey, stop: &AtomicBool) -> Result<Checked, ErrorText> {
    check_and_save_at(home, key, SERVICE, stop)
}

const STAGE: &str = "API key check";
const NOT_CHECKED: &str = "Collab could not check the API key";
/// What happened and what to do, for the key's check and a turn alike.
pub(super) const NOT_ACCEPTED: (&str, &str) = ("OpenAI did not accept the API key", "Check the key for the intended API project, or enter a new key.");
/// A billing or usage limit: it does not pass on its own.
pub(super) const QUOTA_LIMIT: (&str, &str) =
    ("The API project hit a billing or usage limit", "Check the API project's billing and limits. Trying again will not help.");

/// Why the service did not accept or check the key.
fn refused(status: u16, code: Option<&'static str>) -> ErrorText {
    let (title, next, action) = match (status, code) {
        (401, _) => (NOT_ACCEPTED.0, NOT_ACCEPTED.1, Action::UseAnotherApiKey),
        (429, Some(QUOTA)) => (QUOTA_LIMIT.0, QUOTA_LIMIT.1, Action::UseAnotherApiKey),
        (429, Some(RATE)) => ("OpenAI is limiting requests for this API key", "Wait a moment, then try again.", Action::TryAgain),
        (429, _) => (NOT_CHECKED, "The answer names no cause. Check the API project's limits, or try again later.", Action::TryAgain),
        _ => (NOT_CHECKED, REPORT, Action::TryAgain),
    };
    Notice::new(title, next, Detail { stage: STAGE, status: Some(status), code }, Some(action)).into()
}

pub(crate) fn check_and_save_at(home: &Path, mut key: ApiKey, url: &str, stop: &AtomicBool) -> Result<Checked, ErrorText> {
    // developers.openai.com/api/reference/python/resources/models/methods/list
    #[derive(Deserialize)]
    struct Listed {
        data: Vec<Id>,
    }
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }

    let bearer = format!("Bearer {}", key.access(stop)?);
    let check = |e: http::Error| unanswered(NOT_CHECKED, STAGE, e);
    let mut response = http::get(&format!("{url}/models"), &[("Authorization", &bearer)], stop, IDLE).map_err(check)?;
    let models = match response.status {
        200 => {
            let text = response.text(MAX_MODELS).map_err(check)?;
            let list: Listed = serde_json::from_str(&text).map_err(|_| refused(200, Some(LIST_FORMAT)))?;
            let mut ids: Vec<_> = list.data.into_iter().map(|model| model.id).collect();
            // Do not persist or show a service response that echoes the key.
            if ids.iter().any(|id| id.contains(&key.0)) {
                return Err(refused(200, Some(LIST_FORMAT)));
            }
            ids.sort_unstable();
            ids.dedup();
            Some(ids)
        }
        // A key can allow Responses and deny access to the model list.
        403 => None,
        429 => {
            let known = |code: &str| [QUOTA, RATE].into_iter().find(|name| *name == code);
            return Err(refused(429, refusal_code(&mut response, known).map_err(check)?));
        }
        status => return Err(refused(status, None)),
    };
    if stop.load(Ordering::Relaxed) {
        return Err("stopped".into());
    }
    let checked = if models.is_some() { Checked::Listed } else { Checked::ListDenied };
    Saved { key, models }.write(home)?;
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn allow_restricted_keys_without_echoing_refusals_or_replacing_a_key_on_failure() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (key, status, body) in [
                ("fake-first", 200, r#"{"data":[{"id":"gpt-6.2-sol"},{"id":"gpt-5.4-mini"}]}"#),
                ("fake-refused-private", 401, r#"{"error":"fake-refused"}"#),
                ("fake-limited-private", 403, r#"{"error":"fake-limited"}"#),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let headers: Vec<_> = BufReader::new(&mut socket).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                assert_eq!(headers[0], "GET /v1/models HTTP/1.1");
                assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {key}")));
                write!(socket, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let stop = AtomicBool::new(false);
        let save = |key: &str| check_and_save_at(home.path(), ApiKey::parse(key.into()).unwrap(), &url, &stop);
        assert_eq!(save("fake-first"), Ok(Checked::Listed));
        assert_eq!(Saved::read(home.path()).unwrap().unwrap().models.unwrap(), ["gpt-5.4-mini", "gpt-6.2-sol"]);
        assert_eq!(save("fake-refused-private"), Err(refused(401, None)));
        assert_eq!(Saved::read(home.path()).unwrap().unwrap().key.0, "fake-first");
        assert_eq!(save("fake-limited-private"), Ok(Checked::ListDenied));
        assert!(Saved::read(home.path()).unwrap().unwrap().models.is_none());
        server.join().unwrap();
        assert!(save("fake-no-server").is_err());
        assert_eq!(Saved::read(home.path()).unwrap().unwrap().key.0, "fake-limited-private");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::metadata(home.path().join(FILE)).unwrap();
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
            let seen = crate::harness::native::shell::run(
                "if [ \"${OPENAI_API_KEY+x}\" = x ]; then printf set; else printf unset; fi",
                home.path(),
                None,
                Duration::from_secs(2),
                &stop,
                |_| Ok(()),
            )
            .unwrap();
            assert_eq!(seen.output.trim(), if std::env::var_os(ENV).is_some() { "set" } else { "unset" });
        }
        assert!(Saved::remove(home.path()).unwrap());
        assert!(Saved::read(home.path()).unwrap().is_none());
    }

    /// Checks the key "fake-key" against one answer; it replaces no saved key.
    fn refused_key(status: u16, body: &str) -> ErrorText {
        let home = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let key = ApiKey::parse("fake-key".into()).unwrap();
        let err = super::super::models::tests::answered_once(status, body, |url| check_and_save_at(home.path(), key, url, &stop)).unwrap_err();
        assert!(Saved::read(home.path()).unwrap().is_none());
        err
    }

    /// Every body here is synthetic.
    #[test]
    fn synthetic_key_refusals_tell_a_quota_from_a_rate_limit_and_send_one_request() {
        let unchecked = "Collab could not check the API key. Try again. If it repeats, copy the details for a report.";
        let no_cause = "Collab could not check the API key. The answer names no cause. Check the API project's limits, or try again later.";
        for (case, status, body, expected, action) in [
            ("key-400", 400, r#"{"error":{"code":"fixture_unknown"}}"#, format!("{unchecked} (API key check, HTTP 400)"), Action::TryAgain),
            ("key-500", 500, "fixture gateway error", format!("{unchecked} (API key check, HTTP 500)"), Action::TryAgain),
            (
                "key-401",
                401,
                r#"{"error":{"code":"invalid_api_key"}}"#,
                "OpenAI did not accept the API key. Check the key for the intended API project, or enter a new key. (API key check, HTTP 401)".into(),
                Action::UseAnotherApiKey,
            ),
            (
                "key-429 quota",
                429,
                r#"{"error":{"code":"insufficient_quota","type":"insufficient_quota","message":"fixture message"}}"#,
                "The API project hit a billing or usage limit. Check the API project's billing and limits. Trying again will not help. (API key check, HTTP 429, insufficient_quota)".into(),
                Action::UseAnotherApiKey,
            ),
            (
                "key-429 rate",
                429,
                r#"{"error":{"code":"rate_limit_exceeded"}}"#,
                "OpenAI is limiting requests for this API key. Wait a moment, then try again. (API key check, HTTP 429, rate_limit_exceeded)".into(),
                Action::TryAgain,
            ),
            (
                "key-429 unknown",
                429,
                r#"{"error":{"code":"fixture_unknown"}}"#,
                format!("{no_cause} (API key check, HTTP 429, unrecognized code)"),
                Action::TryAgain,
            ),
            // Only error.code tells the two limits apart: no type, message or other shape does.
            (
                "key-429 no code",
                429,
                r#"{"error":{"code":null,"type":"insufficient_quota","message":"insufficient_quota"}}"#,
                format!("{no_cause} (API key check, HTTP 429)"),
                Action::TryAgain,
            ),
            ("key-429 text", 429, r#"{"error":"insufficient_quota"}"#, format!("{no_cause} (API key check, HTTP 429)"), Action::TryAgain),
            ("key-shape", 200, "{}", format!("{unchecked} (API key check, HTTP 200, model_list_format)"), Action::TryAgain),
            ("key-echo", 200, r#"{"data":[{"id":"x-fake-key"}]}"#, format!("{unchecked} (API key check, HTTP 200, model_list_format)"), Action::TryAgain),
        ] {
            let err = refused_key(status, body);
            assert_eq!(err.as_str(), expected, "{case}");
            assert!(matches!(err, ErrorText::Notice(notice) if notice.action == Some(action)), "{case}");
        }
    }

    #[test]
    fn a_key_refusal_repeats_nothing_the_service_sent() {
        const SECRET: &str = "FIXTURE_ACCESS_KEY.valid_code_chars";
        const SENTENCE: &str = "Private fixture sentence returned from the service.";
        let home = tempfile::tempdir().unwrap();
        super::super::models::HOME.set(Some(home.path().to_owned()));
        let body = serde_json::json!({"error": {"code": SECRET, "message": SENTENCE}, "error_description": SENTENCE}).to_string();
        for (status, shown) in [(400, "HTTP 400"), (401, "HTTP 401"), (429, "unrecognized code"), (500, "HTTP 500")] {
            let err = refused_key(status, &body);
            assert!(!format!("{err:?}").contains(SECRET) && !format!("{err:?}").contains(SENTENCE));
            crate::app::signin::assert_safe_refusal(err, shown, &[SECRET, SENTENCE, "fake-key"]);
        }
        assert!(!super::super::failures::path().unwrap().exists(), "no line in the failures log");
        super::super::models::HOME.set(None);
    }

    #[test]
    fn an_api_key_cannot_add_a_header_or_refresh_on_refusal() {
        assert!(ApiKey::parse("fake\r\nHeader: fake".to_owned()).is_err());
        assert!(serde_json::from_str::<ApiKey>(r#""fake\r\nHeader: fake""#).is_err());
        let mut key = ApiKey::parse(" fake-key\n".to_owned()).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(key.access(&stop).unwrap(), "fake-key");
        assert!(!key.refused("fake-key", &stop).unwrap());
    }
}
