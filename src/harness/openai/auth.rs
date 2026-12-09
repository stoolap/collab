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

//! An OpenAI member's login (task 933, semih #9295): a Sign in with ChatGPT
//! token, which its requests carry to the Responses API at api.openai.com.
//! `collab login codex` (task 932, login.rs) gives the token.

use std::sync::atomic::AtomicBool;

use super::http;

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
    pub fn need(&self) -> crate::harness::login::Need {
        use crate::harness::login::Need;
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
    /// service said of a tool is kept under it (task 985). None when
    /// signed out.
    fn sign_in(&self) -> Option<String> {
        Some(String::new())
    }
}

/// The authentication and response policy for one request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Plan,
    Api,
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
}

/// The login `collab login codex` keeps.
pub fn signed_in() -> Result<Box<dyn Login>, Failure> {
    Ok(Box::new(super::login::Signed::load()?))
}

/// The credential for billed API use or for the existing ChatGPT plan.
/// Resolve this at the boundary, not again after a request fails.
pub enum Credential {
    Plan(Box<super::login::Signed>),
    Api { key: super::api_key::ApiKey, models: Option<Vec<String>>, from_env: bool },
}

/// Find a credential for the official endpoint. This must not be used on
/// the plan's proxy or test endpoint.
pub fn credential() -> Result<Credential, Failure> {
    let home = crate::paths::collab_home().map_err(|_| "Collab cannot find its credential files.")?;
    credential_in(&home, super::login::Signed::before_api(), || std::env::var(super::api_key::ENV))
}

pub(super) fn credential_in(
    home: &std::path::Path,
    plan: Result<Option<super::login::Signed>, Failure>,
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

/// The environment variables for a fake service. They keep their names
/// from before task 1040: the shot scripts and the pilot's proxy set them.
const URL_VAR: &str = "COLLAB_NATIVE_URL";
const TOKEN_VAR: &str = "COLLAB_NATIVE_TOKEN";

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
    let url = local(URL_VAR, url.to_str().ok_or_else(|| format!("{URL_VAR} is not UTF-8"))?)?;
    let login = match std::env::var(TOKEN_VAR) {
        Ok(token) => Ok(Box::new(Token(token)) as Box<dyn Login>),
        Err(_) => signed_in(),
    };
    Ok((url, login))
}

pub(super) type Loaded = Result<Box<dyn Login>, Failure>;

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
}
