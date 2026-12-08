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

//! A native member's login (task 933, semih #9295): a Sign in with ChatGPT
//! token, which its requests carry to the Responses API at api.openai.com.
//! `collab login codex` (task 932, login.rs) gives the token.

use std::sync::atomic::AtomicBool;

use super::http;

/// The service a native member's requests go to.
pub const SERVICE: &str = "https://api.openai.com/v1";
/// Why a member has no login, and what to do.
pub const NOT_SIGNED_IN: &str = "native: not signed in; run `collab login codex`";

/// A login: the token each request carries.
pub trait Login: Send {
    /// The access token for the next request.
    fn access(&mut self, stop: &AtomicBool) -> Result<String, String>;
    /// The service refused `token` (HTTP 401): true when a new token is
    /// to be tried, once; false when the member stops.
    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, String>;
    /// Runs `write`, what this sign-in keeps beside it, while the sign-in
    /// is still the one this login read: Err when it ended or changed
    /// meanwhile, and nothing written.
    fn keep(&mut self, stop: &AtomicBool, write: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        let _ = stop;
        write()
    }
}

/// A token given whole, which no refresh changes.
pub struct Token(pub String);

impl Login for Token {
    fn access(&mut self, _: &AtomicBool) -> Result<String, String> {
        Ok(self.0.clone())
    }
    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, String> {
        Ok(false)
    }
}

/// The login `collab login codex` keeps.
pub fn signed_in() -> Result<Box<dyn Login>, String> {
    Ok(Box::new(super::login::Signed::load()?))
}

/// Where a member's requests go, and the login they carry: SERVICE, or
/// COLLAB_NATIVE_URL for a test's fake service or the pilot's proxy; the
/// signed-in login, or COLLAB_NATIVE_TOKEN for a fake service. That url is
/// on this machine only, so the token goes nowhere else.
pub fn login() -> Result<(String, Box<dyn Login>), String> {
    let Some(url) = std::env::var_os("COLLAB_NATIVE_URL") else { return Ok((SERVICE.to_owned(), signed_in()?)) };
    let url = local("COLLAB_NATIVE_URL", url.to_str().ok_or("COLLAB_NATIVE_URL is not UTF-8")?)?;
    match std::env::var("COLLAB_NATIVE_TOKEN") {
        Ok(token) => Ok((url, Box::new(Token(token)))),
        Err(_) => Ok((url, signed_in()?)),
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
        let local = |url| local("COLLAB_NATIVE_URL", url);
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
