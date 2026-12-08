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

//! A native member's login (task 884): the one `codex login` keeps in
//! $CODEX_HOME/auth.json, a ChatGPT login or an API key. A ChatGPT access
//! token is refreshed as codex refreshes it, under codex's own auth.lock,
//! so codex and collab never spend one refresh token twice.

use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::http;

/// Where a ChatGPT login's tokens are refreshed.
pub const REFRESH_URL: &str = "https://auth.openai.com/oauth/token";
/// codex's OAuth client, whose login the tokens are.
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// An access token this close to its end is refreshed first, as codex does.
const WINDOW: i64 = 5 * 60;
/// A token whose end its JWT does not say is refreshed after this, as codex.
const STALE: i64 = 8 * 24 * 60 * 60;
/// The longest a refresh waits with nothing heard.
const IDLE: Duration = Duration::from_secs(45);
/// How often a wait for auth.lock looks at /stop.
const LOCK_TICK: Duration = Duration::from_millis(100);
/// The most of a refresh's answer read.
const BODY_MAX: usize = 64 << 10;

#[derive(Debug)]
pub enum Error {
    /// No login collab can use; what to do is in the text.
    NoLogin(String),
    /// The refresh token was refused: only a new `codex login` helps.
    LoginAgain(String),
    Io(io::Error),
    Http(http::Error),
    /// auth.json or the refresh's answer is not as codex writes it.
    Bad(&'static str),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<http::Error> for Error {
    fn from(e: http::Error) -> Self {
        Error::Http(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoLogin(why) => f.write_str(why),
            Error::LoginAgain(code) => write!(f, "the ChatGPT login was refused ({code}): run `codex login` again"),
            Error::Io(e) => write!(f, "auth.json: {e}"),
            Error::Http(e) => write!(f, "token refresh: {e}"),
            Error::Bad(what) => f.write_str(what),
        }
    }
}

/// codex's home: $CODEX_HOME, else ~/.codex.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".codex")))
}

/// auth.json, the part of it read here.
#[derive(Deserialize)]
struct AuthJson {
    auth_mode: Option<String>,
    #[serde(rename = "OPENAI_API_KEY")]
    api_key: Option<String>,
    tokens: Option<Tokens>,
    last_refresh: Option<String>,
}

#[derive(Deserialize)]
struct Tokens {
    #[serde(default)]
    id_token: String,
    access_token: String,
    refresh_token: String,
    account_id: Option<String>,
}

/// A JWT's claims, the part of them read here.
#[derive(Deserialize)]
struct Claims {
    exp: Option<i64>,
    #[serde(rename = "https://api.openai.com/auth")]
    auth: Option<AuthClaims>,
}

#[derive(Deserialize)]
struct AuthClaims {
    chatgpt_account_id: Option<String>,
}

/// A refresh's answer: each token given is a new one.
#[derive(Deserialize)]
struct Refreshed {
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
}

/// A login, as a request to the model's service carries it.
#[derive(Debug, PartialEq, Eq)]
pub struct Auth {
    /// "Bearer …", the header's value as sent.
    authorization: String,
    /// The ChatGPT workspace; none with an API key.
    account: Option<String>,
    /// A ChatGPT login's refresh token; none with an API key.
    refresh: Option<String>,
    /// When the access token ends, in unix seconds, if its JWT says.
    expires: Option<i64>,
    /// When it was last refreshed, in unix seconds.
    last_refresh: Option<i64>,
}

impl Auth {
    /// The login in `home`'s auth.json.
    pub fn load(home: &Path) -> Result<Auth, Error> {
        Auth::from_value(&read(home)?)
    }

    fn from_value(v: &Value) -> Result<Auth, Error> {
        let f = AuthJson::deserialize(v).map_err(|_| Error::Bad("auth.json is not as codex writes it"))?;
        // codex's order: a mode named, else an API key, else ChatGPT tokens
        let mode = f.auth_mode.as_deref().unwrap_or(if f.api_key.is_some() { "apikey" } else { "chatgpt" });
        match (mode, f.api_key, f.tokens) {
            ("apikey", Some(key), _) => Ok(Auth { authorization: format!("Bearer {key}"), account: None, refresh: None, expires: None, last_refresh: None }),
            ("chatgpt", _, Some(t)) => {
                let expires = claims(&t.access_token).and_then(|c| c.exp);
                let account = t.account_id.or_else(|| claims(&t.id_token).and_then(|c| c.auth?.chatgpt_account_id));
                let last_refresh = f.last_refresh.and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok()).map(|t| t.timestamp());
                Ok(Auth { authorization: format!("Bearer {}", t.access_token), account, refresh: Some(t.refresh_token), expires, last_refresh })
            }
            ("apikey" | "chatgpt", ..) => Err(Error::NoLogin("auth.json has no login: run `codex login`".into())),
            (m, ..) => Err(Error::NoLogin(format!("collab uses a ChatGPT login or an API key, not {m}: run `codex login`"))),
        }
    }

    /// Where the model's service is for this login.
    pub fn base_url(&self) -> &'static str {
        if self.refresh.is_some() { "https://chatgpt.com/backend-api/codex" } else { "https://api.openai.com/v1" }
    }

    /// The headers a request carries for this login.
    pub fn headers(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let account = self.account.as_deref().map(|a| ("chatgpt-account-id", a));
        std::iter::once(("Authorization", self.authorization.as_str())).chain(account)
    }

    /// Whether the access token is to be refreshed before it is sent.
    pub fn stale(&self) -> bool {
        self.stale_at(chrono::Utc::now().timestamp())
    }

    /// Whether it is stale at `now`, in unix seconds: real_native asks it
    /// of a later time, so that no refresh comes in the test's turns.
    pub fn stale_at(&self, now: i64) -> bool {
        if self.refresh.is_none() {
            return false;
        }
        match (self.expires, self.last_refresh) {
            (Some(end), _) => end <= now + WINDOW,
            (None, Some(last)) => last < now - STALE,
            (None, None) => false,
        }
    }

    /// Refreshes a ChatGPT login at `url` and keeps the new tokens in
    /// `home`'s auth.json; one another program refreshed while this waited
    /// for the lock is taken as it is, unless it is stale too. An API key is
    /// left as it is.
    pub fn refresh(&mut self, home: &Path, url: &str, stop: &AtomicBool) -> Result<(), Error> {
        if self.refresh.is_none() {
            return Ok(());
        }
        let lock = File::options().read(true).write(true).create(true).truncate(false).open(home.join("auth.lock"))?;
        // unlocked when `lock` is dropped, at any return; /stop is seen
        // while another program holds it
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if stop.load(Ordering::Relaxed) => return Err(Error::Http(http::Error::Stopped)),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(LOCK_TICK),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        let mut v = read(home)?;
        let now = Auth::from_value(&v)?;
        if now.refresh != self.refresh || now.authorization != self.authorization {
            *self = now;
            if !self.stale() {
                return Ok(());
            }
        }
        let token = self.refresh.as_deref().unwrap_or_default();
        let body = serde_json::json!({"client_id": CLIENT_ID, "grant_type": "refresh_token", "refresh_token": token});
        let mut res = http::post(url, &[], body.to_string().as_bytes(), &[], stop, IDLE)?;
        let text = res.text(BODY_MAX)?;
        if !(200..300).contains(&res.status) {
            return Err(refused(res.status, &text).unwrap_or(Error::Http(http::Error::Status(res.status, String::new()))));
        }
        let new: Refreshed = serde_json::from_str(&text).map_err(|_| Error::Bad("the token refresh's answer is not JSON as expected"))?;
        let tokens = v.get_mut("tokens").and_then(Value::as_object_mut).ok_or(Error::Bad("auth.json has no tokens"))?;
        for (key, value) in [("id_token", new.id_token), ("access_token", new.access_token), ("refresh_token", new.refresh_token)] {
            if let Some(value) = value {
                tokens.insert(key.into(), Value::String(value));
            }
        }
        let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        v.as_object_mut().ok_or(Error::Bad("auth.json is not an object"))?.insert("last_refresh".into(), Value::String(stamp));
        let next = Auth::from_value(&v)?;
        write(home, &v)?;
        *self = next;
        Ok(())
    }
}

/// A refusal of the refresh token itself, which only a new login mends; a
/// body that may echo a secret is not kept.
fn refused(status: u16, body: &str) -> Option<Error> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let error = v.get("error");
    let code = error.and_then(|e| e.as_str().or_else(|| e.get("code")?.as_str())).unwrap_or("");
    let known = ["refresh_token_expired", "refresh_token_reused", "refresh_token_invalidated"].iter().find(|k| code.eq_ignore_ascii_case(k));
    match known {
        Some(k) => Some(Error::LoginAgain((*k).into())),
        None if status == 401 => Some(Error::LoginAgain("unauthorized".into())),
        None if status == 400 && code.eq_ignore_ascii_case("invalid_grant") => Some(Error::LoginAgain("invalid_grant".into())),
        None => None,
    }
}

/// Where the model's service is: the `openai_base_url` that `home`'s
/// config.toml names, with a ChatGPT login or an API key alike, as codex
/// (model-provider-info/src/lib.rs, to_api_provider); else the login's
/// own. A value collab cannot read, or plain http to another machine,
/// is an error: the request carries the login's token.
pub fn base_url(home: &Path, auth: &Auth) -> Result<String, String> {
    let file = home.join("config.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(auth.base_url().to_owned()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    match config_base_url(&text) {
        Ok(Some(url)) => Ok(url),
        Ok(None) => Ok(auth.base_url().to_owned()),
        Err(why) => Err(format!("openai_base_url in {}: {why}", file.display())),
    }
}

/// config.toml's top-level `openai_base_url`, read as TOML; one in a
/// table is not it. Its value is a string that the request's own parser
/// (http::split) reads: https, or http to this machine alone.
fn config_base_url(text: &str) -> Result<Option<String>, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| format!("the file is not TOML: {}", e.message()))?;
    let Some(value) = table.get("openai_base_url") else { return Ok(None) };
    let url = value.as_str().ok_or("it is not a string")?.trim_end_matches('/');
    let (tls, _, host, _, _) = http::split(url).map_err(|e| e.to_string())?;
    if !tls && !matches!(host, "127.0.0.1" | "::1" | "localhost") {
        return Err("plain http goes only to 127.0.0.1, ::1 or localhost: use https".into());
    }
    Ok(Some(url.to_owned()))
}

fn read(home: &Path) -> Result<Value, Error> {
    let text = match std::fs::read_to_string(home.join("auth.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Error::NoLogin("no codex login: run `codex login`".into())),
        Err(e) => return Err(e.into()),
    };
    serde_json::from_str(&text).map_err(|_| Error::Bad("auth.json is not JSON"))
}

/// auth.json written whole or not at all, readable by its owner only.
fn write(home: &Path, v: &Value) -> Result<(), Error> {
    let mut tmp = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer_pretty(&mut tmp, v).map_err(io::Error::from)?;
    tmp.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file().set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(home.join("auth.json")).map_err(|e| e.error)?;
    Ok(())
}

/// A JWT's claims; none if it is not one.
fn claims(jwt: &str) -> Option<Claims> {
    let payload = jwt.split('.').nth(1)?;
    serde_json::from_slice(&base64url(payload)?).ok()
}

/// base64url, padded or not, as a JWT's parts are.
fn base64url(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;

    fn b64(b: &[u8]) -> String {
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

    fn jwt(claims: Value) -> String {
        format!("{}.{}.sig", b64(br#"{"alg":"none"}"#), b64(claims.to_string().as_bytes()))
    }

    /// A ChatGPT login whose access token ends at `exp`, with a field
    /// collab does not know, which a refresh must keep.
    fn chatgpt(exp: i64) -> Value {
        let id = jwt(serde_json::json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct-1"}}));
        serde_json::json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": {"id_token": id,
            "access_token": jwt(serde_json::json!({"exp": exp})), "refresh_token": "rt-1"},
            "last_refresh": "2026-12-01T00:00:00Z", "agent_identity": {"kept": true}})
    }

    fn home_with(v: &Value) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("auth.json"), v.to_string()).unwrap();
        home
    }

    /// A token endpoint for one request: hands back its body, answers
    /// `status` with `answer`.
    fn token_server(status: u16, answer: Value) -> (String, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/oauth/token", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let a = answer.to_string();
            write!(s, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\n\r\n{a}", a.len()).unwrap();
            String::from_utf8(body).unwrap()
        });
        (url, t)
    }

    fn headers(a: &Auth) -> Vec<(&str, String)> {
        a.headers().map(|(k, v)| (k, v.to_owned())).collect()
    }

    #[test]
    fn a_chatgpt_login_sends_its_token_and_workspace() {
        let v = chatgpt(2_000_000_000);
        let home = home_with(&v);
        let a = Auth::load(home.path()).unwrap();
        let access = v["tokens"]["access_token"].as_str().unwrap();
        assert_eq!(headers(&a), [("Authorization", format!("Bearer {access}")), ("chatgpt-account-id", "acct-1".into())]);
        assert_eq!(a.base_url(), "https://chatgpt.com/backend-api/codex");
        assert_eq!(a.expires, Some(2_000_000_000));
    }

    #[test]
    fn config_toml_s_openai_base_url_is_the_service_as_codex_reads_it() {
        let home = home_with(&chatgpt(2_000_000_000));
        let a = Auth::load(home.path()).unwrap();
        // no file: the login's own
        let own = "https://chatgpt.com/backend-api/codex";
        assert_eq!(base_url(home.path(), &a).unwrap(), own);
        let at = |toml: &str| {
            std::fs::write(home.path().join("config.toml"), toml).unwrap();
            base_url(home.path(), &a)
        };
        // quoted, with a trailing comment; with a ChatGPT login too
        assert_eq!(at("model = \"m\"\nopenai_base_url = \"http://127.0.0.1:9/v1/\"  # local\n").unwrap(), "http://127.0.0.1:9/v1");
        assert_eq!(at("openai_base_url = \"http://[::1]:9/v1\"\n").unwrap(), "http://[::1]:9/v1");
        assert_eq!(at("openai_base_url = \"http://[::1]/v1\"\n").unwrap(), "http://[::1]/v1");
        assert_eq!(at("openai_base_url = \"https://proxy.example/v1\"\n").unwrap(), "https://proxy.example/v1");
        // TOML's other ways to write the same key and value
        assert_eq!(at("\"openai_base_url\" = 'http://localhost:9/v1'\n").unwrap(), "http://localhost:9/v1");
        assert_eq!(at("openai_base_url = \"http://127.0.0.1\\u003a9/v1\"\n").unwrap(), "http://127.0.0.1:9/v1");
        // in a table, in another key's multi-line string, or another key:
        // the login's own
        assert_eq!(at("[profiles.x]\nopenai_base_url = \"http://x/v1\"\n").unwrap(), own);
        assert_eq!(at("note = \"\"\"\nopenai_base_url = \"http://10.0.0.1/v1\"\n\"\"\"\n").unwrap(), own);
        assert_eq!(at("openai_base_url_x = \"http://x/v1\"\n").unwrap(), own);
        // after an array whose lines look like a table: still the top level
        assert_eq!(at("x = [\n  [1],\n]\nopenai_base_url = \"http://[::1]:9/v1\"\n").unwrap(), "http://[::1]:9/v1");
        // one collab cannot read, or plain http to another machine, is an
        // error that names the key and the file
        for bad in [
            "openai_base_url = http://127.0.0.1/v1",
            "openai_base_url = \"http://127.0.0.1/v1\" x",
            "openai_base_url = 1",
            "openai_base_url = \"\"",
            "openai_base_url = \"http://10.0.0.1/v1\"",
            "openai_base_url = \"http://localhost:80@evil.example/v1\"",
            "openai_base_url = \"ftp://x/v1\"",
            "openai_base_url = \"http://127.0.0.1:99999/v1\"",
            "openai_base_url = \"http://[::1]:x/v1\"",
            "openai_base_url = \"http://[::1/v1\"",
            "openai_base_url = \"http://[::1]x]/v1\"",
            "openai_base_url = \"http://127.0.0.1/v1\\r\\nX: y\"",
            "openai_base_url = \"http://127.0.0.1/v 1\"",
        ] {
            let e = at(bad).unwrap_err();
            assert!(e.starts_with("openai_base_url in ") && e.contains("config.toml"), "{bad}: {e}");
        }
    }

    #[test]
    fn an_api_key_sends_only_itself_and_is_never_refreshed() {
        let home = home_with(&serde_json::json!({"OPENAI_API_KEY": "sk-1"}));
        let mut a = Auth::load(home.path()).unwrap();
        assert_eq!(headers(&a), [("Authorization", "Bearer sk-1".to_owned())]);
        assert_eq!(a.base_url(), "https://api.openai.com/v1");
        assert_eq!(base_url(home.path(), &a).unwrap(), "https://api.openai.com/v1");
        assert!(!a.stale_at(i64::MAX - WINDOW));
        // no request: the url would refuse one
        a.refresh(home.path(), "http://127.0.0.1:1/", &AtomicBool::new(false)).unwrap();
    }

    #[test]
    fn no_login_or_another_kind_is_an_error_not_a_panic() {
        let empty = tempfile::tempdir().unwrap();
        assert!(matches!(Auth::load(empty.path()), Err(Error::NoLogin(_))));
        for v in [serde_json::json!({"auth_mode": "agentIdentity"}), serde_json::json!({"auth_mode": "chatgpt"}), serde_json::json!({})] {
            assert!(matches!(Auth::load(home_with(&v).path()), Err(Error::NoLogin(_))), "{v}");
        }
        for v in [serde_json::json!([1]), serde_json::json!({"tokens": 3})] {
            assert!(matches!(Auth::load(home_with(&v).path()), Err(Error::Bad(_))), "{v}");
        }
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("auth.json"), "{").unwrap();
        assert!(matches!(Auth::load(home.path()), Err(Error::Bad(_))));
    }

    #[test]
    fn a_token_near_its_end_or_long_unrefreshed_is_stale() {
        let home = home_with(&chatgpt(1_000_000));
        let a = Auth::load(home.path()).unwrap();
        assert!(!a.stale_at(1_000_000 - WINDOW - 1));
        assert!(a.stale_at(1_000_000 - WINDOW));
        // a token with no exp: by its last refresh
        let mut v = chatgpt(0);
        v["tokens"]["access_token"] = "opaque".into();
        let a = Auth::load(home_with(&v).path()).unwrap();
        let last = chrono::DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z").unwrap().timestamp();
        assert_eq!((a.expires, a.last_refresh), (None, Some(last)));
        assert!(!a.stale_at(last + STALE));
        assert!(a.stale_at(last + STALE + 1));
    }

    #[test]
    fn a_refresh_keeps_the_new_tokens_and_every_other_field() {
        let home = home_with(&chatgpt(1_000_000));
        let mut a = Auth::load(home.path()).unwrap();
        let access = jwt(serde_json::json!({"exp": 2_000_000_000}));
        let (url, server) = token_server(200, serde_json::json!({"access_token": access, "refresh_token": "rt-2"}));
        a.refresh(home.path(), &url, &AtomicBool::new(false)).unwrap();
        let sent: Value = serde_json::from_str(&server.join().unwrap()).unwrap();
        assert_eq!(sent, serde_json::json!({"client_id": CLIENT_ID, "grant_type": "refresh_token", "refresh_token": "rt-1"}));
        assert_eq!((a.refresh.as_deref(), a.expires), (Some("rt-2"), Some(2_000_000_000)));
        assert_eq!(a.account.as_deref(), Some("acct-1"));
        assert!(!a.stale());
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(home.path().join("auth.json")).unwrap()).unwrap();
        assert_eq!(kept["agent_identity"], serde_json::json!({"kept": true}));
        assert_eq!(kept["tokens"]["refresh_token"], "rt-2");
        assert_eq!(Auth::load(home.path()).unwrap(), a);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.path().join("auth.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_refused_refresh_token_asks_for_a_login_and_leaves_the_file() {
        for (status, answer) in [
            (400, serde_json::json!({"error": {"code": "refresh_token_reused"}})),
            (400, serde_json::json!({"error": "invalid_grant"})),
            (401, serde_json::json!({})),
        ] {
            let v = chatgpt(1_000_000);
            let home = home_with(&v);
            let mut a = Auth::load(home.path()).unwrap();
            let (url, server) = token_server(status, answer);
            let e = a.refresh(home.path(), &url, &AtomicBool::new(false)).unwrap_err();
            server.join().unwrap();
            assert!(matches!(e, Error::LoginAgain(_)), "{status}: {e}");
            assert_eq!(std::fs::read_to_string(home.path().join("auth.json")).unwrap(), v.to_string());
        }
        // a server error may pass: not a login's fault
        let home = home_with(&chatgpt(1_000_000));
        let mut a = Auth::load(home.path()).unwrap();
        let (url, server) = token_server(503, serde_json::json!({}));
        let e = a.refresh(home.path(), &url, &AtomicBool::new(false)).unwrap_err();
        server.join().unwrap();
        assert!(matches!(e, Error::Http(http::Error::Status(503, _))), "{e}");
    }

    #[test]
    fn tokens_another_program_refreshed_are_taken_with_no_request() {
        let home = home_with(&chatgpt(1_000_000));
        let mut a = Auth::load(home.path()).unwrap();
        let mut v = chatgpt(2_000_000_000);
        v["tokens"]["refresh_token"] = "rt-codex".into();
        std::fs::write(home.path().join("auth.json"), v.to_string()).unwrap();
        // a request would fail: nothing listens there
        a.refresh(home.path(), "http://127.0.0.1:1/", &AtomicBool::new(false)).unwrap();
        assert_eq!((a.refresh.as_deref(), a.expires), (Some("rt-codex"), Some(2_000_000_000)));
    }

    #[test]
    fn tokens_another_program_wrote_still_stale_are_refreshed() {
        let home = home_with(&chatgpt(1_000_000));
        let mut a = Auth::load(home.path()).unwrap();
        let mut v = chatgpt(1_000_000);
        v["tokens"]["refresh_token"] = "rt-codex".into();
        std::fs::write(home.path().join("auth.json"), v.to_string()).unwrap();
        let (url, server) = token_server(200, serde_json::json!({"access_token": jwt(serde_json::json!({"exp": 2_000_000_000})), "refresh_token": "rt-2"}));
        a.refresh(home.path(), &url, &AtomicBool::new(false)).unwrap();
        let sent: Value = serde_json::from_str(&server.join().unwrap()).unwrap();
        assert_eq!(sent["refresh_token"], "rt-codex", "the token on file is spent, not the old one");
        assert_eq!((a.refresh.as_deref(), a.expires), (Some("rt-2"), Some(2_000_000_000)));
    }

    #[test]
    fn stop_ends_a_wait_for_the_lock() {
        let home = home_with(&chatgpt(1_000_000));
        let mut a = Auth::load(home.path()).unwrap();
        // another program holds the lock
        let held = File::options().read(true).write(true).create(true).truncate(false).open(home.path().join("auth.lock")).unwrap();
        held.lock().unwrap();
        let stop = AtomicBool::new(false);
        let start = std::time::Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            let e = a.refresh(home.path(), "http://127.0.0.1:1/", &stop).unwrap_err();
            assert!(matches!(e, Error::Http(http::Error::Stopped)), "{e}");
        });
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn base64url_reads_padded_and_unpadded() {
        assert_eq!(base64url("aGk").unwrap(), b"hi");
        assert_eq!(base64url("aGk=").unwrap(), b"hi");
        assert_eq!(base64url(&b64(b"\xff\xfe\xfd\x00")).unwrap(), b"\xff\xfe\xfd\x00");
        assert!(base64url("a b").is_none());
    }
}
