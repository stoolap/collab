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

//! An OpenAI-compatible custom endpoint: its base URL, its secret API key,
//! and the dynamic model catalog read from `GET /models`. Kept in collab's
//! home apart from the official OpenAI API key and the ChatGPT sign-in.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{auth, oauth};
use crate::harness::http;

/// Prefix for models assigned to members on the OpenAI-compatible provider.
pub const PREFIX: &str = "compatible/";
/// Fixed mask shown on screens when a key is saved; never derived from the key.
pub const MASK: &str = "••••••••";
/// Message shown when a member or refresh needs a connection that is missing.
pub const NOT_CONFIGURED: &str = "OpenAI Compatible: not configured. Use /login compatible to set the API base URL and API key.";

pub(crate) const FILE: &str = "openai-compatible.json";
const MAX_MODELS: usize = 8 << 20;
const IDLE: Duration = Duration::from_secs(30);
const MODEL_ID_MAX: usize = 256;
const DISPLAY_NAME_MAX: usize = 256;
/// Short placeholder keys ("1", "x", "local", "ollama") are common for local
/// servers and can naturally appear inside URLs or model names ("mixtral",
/// "llama3"). Substring echo rejection applies only to real-length secrets.
const ECHO_SECRET_MIN_LEN: usize = 16;

fn echoes_secret(text: &str, secret: &str) -> bool {
    secret.len() >= ECHO_SECRET_MIN_LEN && text.contains(secret)
}

/// Returns whether `id` is a safe, non-empty model identifier.
/// Preserves characters such as `/`, `:`, `.`, `-`, `_`, `@`, and `+`.
pub fn valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MODEL_ID_MAX && id.bytes().all(|b| b.is_ascii_graphic())
}

/// Formats `slug` as a member model identifier (`compatible/<slug>`).
pub fn member_model(slug: &str) -> String {
    format!("{PREFIX}{slug}")
}

/// Strips only the leading `compatible/` prefix once, preserving `/` and `:`
/// inside the remote model ID (for example `qwen/qwen3-coder:free`).
pub fn model_slug(model: &str) -> Option<&str> {
    model.strip_prefix(PREFIX).filter(|slug| valid_model_id(slug))
}

/// Validates and normalizes an API base URL.
/// Allows `https://` for remote endpoints and `http://` only for loopback
/// (`localhost`, `127.0.0.0/8`, `::1`). Never echoes the input in errors.
pub fn parse_base_url(input: &str) -> Result<String, &'static str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter an API base URL (for example, https://example.com/v1 or http://localhost:11434/v1).");
    }
    if trimmed.contains(['?', '#']) {
        return Err("The API base URL must not include a query string or fragment.");
    }
    let normalized = trimmed.trim_end_matches('/');
    let (secure, _, host, _, _) = match http::split(normalized) {
        Ok(parts) => parts,
        Err(http::Error::Bad("a url with a user name")) => {
            return Err("The API base URL must not include user credentials.");
        }
        Err(http::Error::Bad("not an http or https url")) => {
            return Err("The API base URL must start with https:// (or http:// for localhost).");
        }
        Err(_) => {
            return Err("Enter a valid API base URL (for example, https://example.com/v1 or http://localhost:11434/v1).");
        }
    };
    if !secure && !is_loopback_host(host) {
        return Err("Plain http:// is only allowed for localhost (127.0.0.1, ::1, or localhost); use https:// for remote endpoints.");
    }
    Ok(normalized.to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// A secret API key for an OpenAI-compatible endpoint.
/// Never include its value in `Debug`, logs, or user-facing errors.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct CompatibleKey(String);

impl std::fmt::Debug for CompatibleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CompatibleKey([REDACTED])")
    }
}

impl CompatibleKey {
    pub fn parse(key: String) -> Result<Self, &'static str> {
        let value = key.trim();
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter a valid API key.");
        }
        Ok(Self(if value.len() == key.len() { key } else { value.to_owned() }))
    }

    pub(in crate::harness::openai) fn secret(&self) -> &str {
        &self.0
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

impl TryFrom<String> for CompatibleKey {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<CompatibleKey> for String {
    fn from(key: CompatibleKey) -> Self {
        key.0
    }
}

/// A model discovered from an OpenAI-compatible `GET /models` endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibleModel {
    /// Exact model ID sent in `POST /chat/completions`.
    pub slug: String,
    /// Human-readable label when provided cleanly, else `slug`.
    pub display_name: String,
    /// Context window in tokens when reported by the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

/// Non-secret summary of a saved connection for status and setup screens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionSummary {
    pub base_url: String,
    pub masked_key: &'static str,
    pub model_count: usize,
}

/// Saved OpenAI-compatible connection and its last validated model catalog.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Saved {
    pub base_url: String,
    pub key: CompatibleKey,
    pub models: Vec<CompatibleModel>,
}

impl std::fmt::Debug for Saved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Saved").field("base_url", &self.base_url).field("key", &"[REDACTED]").field("models", &self.models.len()).finish()
    }
}

impl Saved {
    /// Fingerprint of `(base_url, key)` so callers detect credential changes
    /// without keeping or comparing raw secrets.
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.base_url.as_bytes());
        hasher.update([0]);
        hasher.update(self.key.secret().as_bytes());
        hasher.finalize().into()
    }

    pub fn summary(&self) -> ConnectionSummary {
        ConnectionSummary { base_url: self.base_url.clone(), masked_key: MASK, model_count: self.models.len() }
    }

    fn write(&self, home: &Path) -> Result<(), String> {
        oauth::write_secret(home, FILE, self).map_err(|_| "Collab cannot save the OpenAI-compatible settings.".to_owned())?;
        cache_put(&home.join(FILE), self.models.clone().into());
        Ok(())
    }

    pub fn read(home: &Path) -> Result<Option<Self>, String> {
        match std::fs::read(home.join(FILE)) {
            Ok(bytes) => {
                let saved: Self = serde_json::from_slice(&bytes).map_err(|_| "Collab cannot read the saved OpenAI-compatible settings.".to_owned())?;
                let url = parse_base_url(&saved.base_url).map_err(|_| "The saved OpenAI-compatible base URL is not valid.".to_owned())?;
                if echoes_secret(&url, saved.key.secret())
                    || saved
                        .models
                        .iter()
                        .any(|m| !valid_model_id(&m.slug) || echoes_secret(&m.slug, saved.key.secret()) || echoes_secret(&m.display_name, saved.key.secret()))
                {
                    return Err("The saved OpenAI-compatible settings are not valid.".to_owned());
                }
                Ok(Some(Self { base_url: url, ..saved }))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Collab cannot read the saved OpenAI-compatible settings.".to_owned()),
        }
    }

    pub fn remove(home: &Path) -> Result<bool, String> {
        let path = home.join(FILE);
        let removed = match std::fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(_) => return Err("Collab cannot remove the saved OpenAI-compatible settings.".to_owned()),
        };
        cache_clear(&path);
        Ok(removed)
    }
}

/// Resolves collab's home directory on the calling thread.
pub(crate) fn home_dir() -> Result<PathBuf, String> {
    super::api_key::home().map_err(str::to_owned)
}

struct CompatibleLogin {
    home: PathBuf,
    key: CompatibleKey,
    fingerprint: [u8; 32],
}

impl auth::Login for CompatibleLogin {
    fn route(&self) -> auth::Route {
        auth::Route::Compatible
    }

    fn access(&mut self, stop: &AtomicBool) -> Result<String, auth::Failure> {
        if stop.load(Ordering::Acquire) {
            return Err("stopped".into());
        }
        let current = Saved::read(&self.home)?.ok_or_else(|| auth::Failure::SignIn(NOT_CONFIGURED.to_owned()))?;
        if current.fingerprint() != self.fingerprint {
            return Err("The OpenAI-compatible connection changed. Send the request again.".into());
        }
        Ok(self.key.secret().to_owned())
    }

    fn refused(&mut self, _: &str, _: &AtomicBool) -> Result<bool, auth::Failure> {
        Ok(false)
    }

    fn sign_in(&self) -> Option<String> {
        None
    }
}

/// Resolves the saved OpenAI-compatible base URL and login from `home`.
pub(crate) fn effective_in(home: &Path) -> (String, auth::Loaded) {
    match Saved::read(home) {
        Ok(Some(saved)) => {
            let base_url = saved.base_url.clone();
            let fingerprint = saved.fingerprint();
            (base_url, Ok(Box::new(CompatibleLogin { home: home.to_owned(), key: saved.key, fingerprint })))
        }
        Ok(None) => (String::new(), Err(auth::Failure::SignIn(NOT_CONFIGURED.to_owned()))),
        Err(err) => (String::new(), Err(auth::Failure::Other(err))),
    }
}

/// Checks the connection against `GET {base_url}/models` and saves it in
/// collab's home. On failure or cancellation, existing saved settings stay intact.
pub fn connect_and_save(base_url: &str, key: String, stop: &AtomicBool) -> Result<ConnectionSummary, String> {
    let home = super::api_key::home()?;
    connect_and_save_in(&home, base_url, key, stop).map(|saved| saved.summary())
}

pub fn connect_and_save_in(home: &Path, base_url: &str, key: String, stop: &AtomicBool) -> Result<Saved, String> {
    let key = CompatibleKey::parse(key)?;
    let base_url = parse_base_url(base_url)?;
    if echoes_secret(&base_url, key.secret()) {
        return Err("The API base URL must not contain the API key.".to_owned());
    }
    let models = fetch_models(&base_url, &key, stop)?;
    if stop.load(Ordering::Relaxed) {
        return Err("stopped".to_owned());
    }
    let saved = Saved { base_url, key, models };
    saved.write(home)?;
    Ok(saved)
}

/// Re-fetches `GET /models` using the saved base URL and key, updating only
/// the cached catalog when the same connection is still saved.
pub fn refresh_catalog(stop: &AtomicBool) -> Result<Arc<[CompatibleModel]>, String> {
    let home = super::api_key::home()?;
    refresh_catalog_in(&home, stop)
}

pub fn refresh_catalog_in(home: &Path, stop: &AtomicBool) -> Result<Arc<[CompatibleModel]>, String> {
    let saved = Saved::read(home)?.ok_or_else(|| NOT_CONFIGURED.to_owned())?;
    let expected = saved.fingerprint();
    let models = fetch_models(&saved.base_url, &saved.key, stop)?;
    if stop.load(Ordering::Relaxed) {
        return Err("stopped".to_owned());
    }
    let current = Saved::read(home)?.ok_or_else(|| "The OpenAI-compatible connection was removed while models were loading.".to_owned())?;
    if current.fingerprint() != expected {
        return Err("The OpenAI-compatible connection changed while models were loading.".to_owned());
    }
    let updated = Saved { models, ..current };
    updated.write(home)?;
    Ok(updated.models.into())
}

/// Removes the saved OpenAI-compatible connection and its cached catalog.
pub fn remove_here() -> Result<String, String> {
    let home = super::api_key::home()?;
    Ok(if Saved::remove(&home)? { "Saved OpenAI-compatible connection removed." } else { "There is no saved OpenAI-compatible connection." }.to_owned())
}

pub fn configured() -> Result<bool, String> {
    let home = super::api_key::home()?;
    configured_in(&home)
}

pub fn configured_in(home: &Path) -> Result<bool, String> {
    Ok(Saved::read(home)?.is_some())
}

pub fn summary() -> Result<Option<ConnectionSummary>, String> {
    let home = super::api_key::home()?;
    Ok(Saved::read(&home)?.map(|saved| saved.summary()))
}

pub fn changed_at() -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(super::api_key::home().ok()?.join(FILE)).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Cached models from disk, re-read only when the file metadata changes.
pub fn kept() -> Arc<[CompatibleModel]> {
    super::api_key::home().ok().map_or_else(|| Arc::from([]), |home| kept_in(&home))
}

pub fn kept_in(home: &Path) -> Arc<[CompatibleModel]> {
    kept_at(&home.join(FILE))
}

/// Models as `(slug, detail)` pairs for `Features::listed` and pickers.
/// Labels every row clearly as `OpenAI Compatible`, appending a distinct
/// display name when the endpoint reported one.
pub fn listed() -> Vec<(String, String)> {
    kept()
        .iter()
        .map(|m| {
            let detail = if m.display_name != m.slug { format!("OpenAI Compatible · {}", m.display_name) } else { "OpenAI Compatible".to_owned() };
            (m.slug.clone(), detail)
        })
        .collect()
}

/// First discovered member model (`compatible/<slug>`), when configured.
pub fn first_model() -> Option<String> {
    kept().first().map(|m| member_model(&m.slug))
}

/// Context window of `model` (`compatible/<slug>` or bare `<slug>`), when
/// reported by the endpoint's `/models` response.
pub fn window(model: &str) -> Option<u64> {
    let slug = model.strip_prefix(PREFIX).unwrap_or(model);
    kept().iter().find(|m| m.slug == slug).and_then(|m| m.window)
}

pub fn window_in(home: &Path, model: &str) -> Option<u64> {
    let slug = model.strip_prefix(PREFIX).unwrap_or(model);
    kept_in(home).iter().find(|m| m.slug == slug).and_then(|m| m.window)
}

type CacheEntry = (PathBuf, Option<(SystemTime, u64)>, Arc<[CompatibleModel]>);
static KEPT: Mutex<Option<CacheEntry>> = Mutex::new(None);

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn cache_put(path: &Path, list: Arc<[CompatibleModel]>) {
    let stamp = file_stamp(path);
    *KEPT.lock().unwrap_or_else(PoisonError::into_inner) = Some((path.to_owned(), stamp, list));
}

fn cache_clear(path: &Path) {
    let mut cached = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if cached.as_ref().is_some_and(|(p, ..)| p == path) {
        *cached = None;
    }
}

fn kept_at(path: &Path) -> Arc<[CompatibleModel]> {
    let Some(stamp) = file_stamp(path) else {
        cache_clear(path);
        return Arc::from([]);
    };
    let mut cached = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((p, Some(s), list)) = &*cached
        && p == path
        && *s == stamp
    {
        return list.clone();
    }
    let home = path.parent().unwrap_or_else(|| Path::new("."));
    let list: Arc<[CompatibleModel]> = Saved::read(home).ok().flatten().map(|s| s.models).unwrap_or_default().into();
    *cached = Some((path.to_owned(), Some(stamp), list.clone()));
    list
}

fn fetch_models(base_url: &str, key: &CompatibleKey, stop: &AtomicBool) -> Result<Vec<CompatibleModel>, String> {
    if stop.load(Ordering::Relaxed) {
        return Err("stopped".to_owned());
    }
    let bearer = format!("Bearer {}", key.secret());
    let map_err = |err: http::Error| match err {
        http::Error::Stopped => "stopped".to_owned(),
        http::Error::Idle | http::Error::Late => "The API endpoint timed out while listing models.".to_owned(),
        _ if stop.load(Ordering::Relaxed) => "stopped".to_owned(),
        _ => "Collab could not connect to the API endpoint.".to_owned(),
    };
    let mut response = http::get(&format!("{base_url}/models"), &[("Authorization", &bearer)], stop, IDLE).map_err(map_err)?;
    match response.status {
        200 => {
            let text = response.text(MAX_MODELS).map_err(map_err)?;
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".to_owned());
            }
            parse_models(&text, key.secret())
        }
        401 => Err("The API endpoint rejected the API key (HTTP 401).".to_owned()),
        403 => Err("The API endpoint denied access to the model list (HTTP 403).".to_owned()),
        404 => Err("The API endpoint has no /models route (HTTP 404). Check the API base URL (for example, end with /v1).".to_owned()),
        status => Err(format!("The API endpoint could not list models (HTTP {status}).")),
    }
}

/// Parses an OpenAI-compatible `/models` response (`{"data": [...]}` or
/// `{"models": [...]}`), preserving `/` and `:` in model IDs and reading
/// `context_length`, `max_model_len`, `context_window`, or `max_context_length`.
pub fn parse_models(text: &str, secret: &str) -> Result<Vec<CompatibleModel>, String> {
    let root: Value = serde_json::from_str(text).map_err(|_| "The API endpoint sent an invalid model list.".to_owned())?;
    let entries =
        root.get("data").or_else(|| root.get("models")).and_then(Value::as_array).ok_or_else(|| "The API endpoint sent an invalid model list.".to_owned())?;
    if entries.is_empty() {
        return Err("The API endpoint listed no models.".to_owned());
    }
    let mut models: Vec<CompatibleModel> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(slug) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if echoes_secret(slug, secret) {
            return Err("The API endpoint sent an invalid model list.".to_owned());
        }
        let raw_label = obj.get("display_name").or_else(|| obj.get("name")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        if raw_label.is_some_and(|label| echoes_secret(label, secret)) {
            return Err("The API endpoint sent an invalid model list.".to_owned());
        }
        if !valid_model_id(slug) {
            continue;
        }
        let display_name = match raw_label {
            Some(label) if label.len() <= DISPLAY_NAME_MAX && !label.chars().any(char::is_control) => label.to_owned(),
            _ => slug.to_owned(),
        };
        let window = extract_window(entry);
        if let Some(existing) = models.iter_mut().find(|m| m.slug == slug) {
            if existing.window.is_none() {
                existing.window = window;
            }
            continue;
        }
        models.push(CompatibleModel { slug: slug.to_owned(), display_name, window });
    }
    if models.is_empty() {
        return Err("The API endpoint listed no usable models.".to_owned());
    }
    Ok(models)
}

fn extract_window(entry: &Value) -> Option<u64> {
    for key in ["context_length", "max_model_len", "context_window", "max_context_length"] {
        if let Some(w) = positive_u64(entry.get(key)) {
            return Some(w);
        }
    }
    positive_u64(entry.get("top_provider").and_then(|tp| tp.get("context_length")))
}

fn positive_u64(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    v.as_u64().or_else(|| v.as_str()?.trim().parse::<u64>().ok()).filter(|&n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn model_prefix_strips_only_leading_compatible_once_and_preserves_slashes_and_colons() {
        assert_eq!(member_model("qwen/qwen3-coder:free"), "compatible/qwen/qwen3-coder:free");
        assert_eq!(model_slug("compatible/qwen/qwen3-coder:free"), Some("qwen/qwen3-coder:free"));
        assert_eq!(model_slug("compatible/deepseek/deepseek-chat"), Some("deepseek/deepseek-chat"));
        assert_eq!(model_slug("compatible/meta-llama/llama-3.3-70b:instruct"), Some("meta-llama/llama-3.3-70b:instruct"));
        assert_eq!(model_slug("compatible/compatible/nested:model"), Some("compatible/nested:model"));
        assert_eq!(model_slug("compatible/custom-model"), Some("custom-model"));
        assert_eq!(model_slug("compatible/"), None);
        assert_eq!(model_slug("compatible/bad space"), None);
        assert_eq!(model_slug("compatible/bad\x1b[31m"), None);
        assert_eq!(model_slug("openai/gpt-5.4"), None);
        assert_eq!(model_slug("qwen/qwen3-coder:free"), None);
    }

    #[test]
    fn base_url_allows_https_and_loopback_http_without_echoing_secrets_in_errors() {
        assert_eq!(parse_base_url("  https://openrouter.ai/api/v1/  ").unwrap(), "https://openrouter.ai/api/v1");
        assert_eq!(parse_base_url("https://api.example.com").unwrap(), "https://api.example.com");
        assert_eq!(parse_base_url("http://127.0.0.1:11434/v1/").unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(parse_base_url("http://[::1]:8000/v1").unwrap(), "http://[::1]:8000/v1");
        assert_eq!(parse_base_url("http://localhost:8080/v1").unwrap(), "http://localhost:8080/v1");
        assert_eq!(parse_base_url("http://LOCALHOST:8080/v1").unwrap(), "http://LOCALHOST:8080/v1");

        let accidental_secret = "sk-private-pasted-into-url-991";
        for bad in [
            "",
            "   ",
            accidental_secret,
            "http://api.example.com/v1",
            "http://10.0.0.1:8000/v1",
            "http://192.168.1.10:11434/v1",
            "http://localhost.evil.example/v1",
            "http://localhost:80@evil.example/v1",
            &format!("https://user:{accidental_secret}@example.com/v1"),
            &format!("https://example.com/v1?api_key={accidental_secret}"),
            &format!("https://example.com/v1#{accidental_secret}"),
            "https://example.com/v1\r\nX-Injected: 1",
            "ftp://127.0.0.1:8000/v1",
            "https://",
        ] {
            let err = parse_base_url(bad).unwrap_err();
            assert!(!err.contains(accidental_secret), "URL error leaked input for {bad:?}: {err}");
        }
        assert_eq!(parse_base_url(&format!("https://user:{accidental_secret}@example.com/v1")), Err("The API base URL must not include user credentials."));
        assert_eq!(parse_base_url("ftp://127.0.0.1:8000/v1"), Err("The API base URL must start with https:// (or http:// for localhost)."));
    }

    #[test]
    fn short_placeholder_keys_work_on_local_endpoints_while_long_secrets_reject_echoes() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for expected_key in ["1", "local", "x", "llama"] {
                let (mut socket, _) = listener.accept().unwrap();
                let headers: Vec<_> = BufReader::new(&mut socket).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {expected_key}")));
                let body =
                    r#"{"data":[{"id":"mixtral","name":"Mixtral Local"},{"id":"llama3:8b"},{"id":"bad id with spaces"},{"id":"qwen/qwen3-coder:free"}]}"#;
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    .unwrap();
            }
        });

        let stop = AtomicBool::new(false);
        for (url, key) in [
            (format!("http://127.0.0.1:{port}/v1"), "1"),
            (format!("http://localhost:{port}/v1"), "local"),
            (format!("http://127.0.0.1:{port}/v1"), "x"),
            (format!("http://localhost:{port}/v1"), "llama"),
        ] {
            let saved = connect_and_save_in(home.path(), &url, key.into(), &stop).unwrap();
            assert_eq!(saved.models.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(), ["mixtral", "llama3:8b", "qwen/qwen3-coder:free"]);
            let reread = Saved::read(home.path()).unwrap().unwrap();
            assert_eq!(reread, saved);
        }
        server.join().unwrap();

        // A real-length secret (>= 16 chars) inside the URL is still rejected without network I/O.
        let long_secret = "sk-long-secret-token-12345";
        let url_with_secret = format!("https://example.com/{long_secret}/v1");
        let err = connect_and_save_in(home.path(), &url_with_secret, long_secret.into(), &stop).unwrap_err();
        assert_eq!(err, "The API base URL must not contain the API key.");
    }

    #[test]
    fn catalog_parser_preserves_complex_ids_and_extracts_context_windows() {
        let secret = "sk-compatible-secret-42";
        let payload = serde_json::json!({
            "object": "list",
            "data": [
                {
                    "id": "qwen/qwen3-coder:free",
                    "name": "Qwen: Qwen3 Coder (free)",
                    "context_length": 262144
                },
                {
                    "id": "deepseek/deepseek-chat",
                    "max_model_len": 65536
                },
                {
                    "id": "meta-llama/llama-3.3-70b:instruct",
                    "context_window": 131072
                },
                {
                    "id": "local/mistral-small",
                    "top_provider": { "context_length": "32768" }
                },
                {
                    "id": "custom-model",
                    "context_length": null
                },
                {
                    "id": "deepseek/deepseek-chat",
                    "max_model_len": 999999
                }
            ]
        })
        .to_string();

        let list = parse_models(&payload, secret).unwrap();
        assert_eq!(
            list,
            vec![
                CompatibleModel { slug: "qwen/qwen3-coder:free".into(), display_name: "Qwen: Qwen3 Coder (free)".into(), window: Some(262_144) },
                CompatibleModel { slug: "deepseek/deepseek-chat".into(), display_name: "deepseek/deepseek-chat".into(), window: Some(65_536) },
                CompatibleModel {
                    slug: "meta-llama/llama-3.3-70b:instruct".into(),
                    display_name: "meta-llama/llama-3.3-70b:instruct".into(),
                    window: Some(131_072),
                },
                CompatibleModel { slug: "local/mistral-small".into(), display_name: "local/mistral-small".into(), window: Some(32_768) },
                CompatibleModel { slug: "custom-model".into(), display_name: "custom-model".into(), window: None },
            ]
        );

        // Reject echoed secrets in model ID or display name.
        let echoed_id = serde_json::json!({"data": [{"id": format!("leak/{secret}")}]}).to_string();
        let err = parse_models(&echoed_id, secret).unwrap_err();
        assert!(!err.contains(secret), "{err}");

        let echoed_name = serde_json::json!({"data": [{"id": "safe-model", "name": format!("Name {secret}")}]}).to_string();
        let err = parse_models(&echoed_name, secret).unwrap_err();
        assert!(!err.contains(secret), "{err}");

        // Reject empty, unusable, or malformed lists, while skipping bad individual entries when usable ones exist.
        let mixed = serde_json::json!({"data": ["not-an-object", {"no_id": 1}, {"id": "valid/model:1"}]}).to_string();
        assert_eq!(parse_models(&mixed, secret).unwrap().len(), 1);
        assert_eq!(parse_models(r#"{"data":[]}"#, secret), Err("The API endpoint listed no models.".into()));
        assert_eq!(parse_models(r#"{"data":[{"no_id":1},"bad"]}"#, secret), Err("The API endpoint listed no usable models.".into()));
        assert!(parse_models("not-json", secret).is_err());
    }

    #[test]
    fn fake_server_read_refresh_failure_preservation_and_official_credential_isolation() {
        let home = tempfile::tempdir().unwrap();
        // Seed official OpenAI files in the same collab home to prove strict isolation.
        let official_key_json = r#"{"key":"official-openai-secret","models":["gpt-5.4"]}"#;
        let official_oauth_json =
            r#"{"host_id":"h1","issuer":"https://auth.openai.com","access_token":"official-oauth-token","scopes":["chatgpt.tokens.use.direct"]}"#;
        let official_models_json = r#"[{"slug":"gpt-5.4","display_name":"GPT-5.4","window":1050000,"priority":1}]"#;
        std::fs::write(home.path().join(super::super::api_key::FILE), official_key_json).unwrap();
        std::fs::write(home.path().join(super::super::oauth::FILE), official_oauth_json).unwrap();
        std::fs::write(home.path().join(super::super::models::FILE), official_models_json).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let first_key = "compat-key-alpha-secret";
        let bad_key = "compat-key-rejected-secret";

        let server = std::thread::spawn(move || {
            let steps: [(&str, u16, &str); 5] = [
                (first_key, 200, r#"{"data":[{"id":"qwen/qwen3-coder:free","context_length":262144},{"id":"custom-local"}]}"#),
                (first_key, 200, r#"{"data":[{"id":"qwen/qwen3-coder:free","context_length":262144},{"id":"deepseek/deepseek-chat","max_model_len":65536}]}"#),
                // Refresh failure whose body echoes the secret key.
                (first_key, 500, r#"{"error":{"message":"upstream failure for compat-key-alpha-secret"}}"#),
                // Refresh returning invalid JSON list.
                (first_key, 200, r#"{"data":[]}"#),
                // Attempt to replace connection with a rejected key whose 401 echoes it.
                (bad_key, 401, r#"{"error":{"message":"invalid key compat-key-rejected-secret"}}"#),
            ];
            for (expected_key, status, body) in steps {
                let (mut socket, _) = listener.accept().unwrap();
                let headers: Vec<_> = BufReader::new(&mut socket).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                assert_eq!(headers[0], "GET /v1/models HTTP/1.1");
                assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {expected_key}")));
                write!(socket, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    .unwrap();
            }
        });

        let stop = AtomicBool::new(false);

        // 1. Initial connect & save.
        let saved = connect_and_save_in(home.path(), &url, first_key.into(), &stop).unwrap();
        assert_eq!(saved.base_url, url);
        assert_eq!(saved.summary(), ConnectionSummary { base_url: url.clone(), masked_key: MASK, model_count: 2 });
        assert!(!format!("{saved:?}").contains(first_key));
        assert!(!format!("{:?}", saved.key).contains(first_key));
        assert_eq!(window_in(home.path(), "compatible/qwen/qwen3-coder:free"), Some(262_144));
        assert_eq!(window_in(home.path(), "compatible/custom-local"), None);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(home.path().join(FILE)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }

        // 2. Refresh updates the catalog in place.
        let refreshed = refresh_catalog_in(home.path(), &stop).unwrap();
        assert_eq!(refreshed.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(), ["qwen/qwen3-coder:free", "deepseek/deepseek-chat"]);
        assert_eq!(window_in(home.path(), "compatible/deepseek/deepseek-chat"), Some(65_536));

        // 3. Server 500 during refresh never leaks echoed key and preserves working catalog.
        let err = refresh_catalog_in(home.path(), &stop).unwrap_err();
        assert!(err.contains("HTTP 500") && !err.contains(first_key), "{err}");
        assert_eq!(kept_in(home.path()), refreshed);

        // 4. Empty model list during refresh preserves working catalog.
        let err = refresh_catalog_in(home.path(), &stop).unwrap_err();
        assert!(err.contains("no models") && !err.contains(first_key), "{err}");
        assert_eq!(kept_in(home.path()), refreshed);

        // 5. Rejected replacement key (401) never leaks echoed key and preserves working key & catalog.
        let err = connect_and_save_in(home.path(), &url, bad_key.into(), &stop).unwrap_err();
        assert!(err.contains("HTTP 401") && !err.contains(bad_key) && !err.contains(first_key), "{err}");
        let still_working = Saved::read(home.path()).unwrap().unwrap();
        assert_eq!(still_working.key.secret(), first_key);
        assert_eq!(still_working.models.as_slice(), &*refreshed);

        server.join().unwrap();

        // 6. Unreachable server preserves working settings.
        let err = refresh_catalog_in(home.path(), &stop).unwrap_err();
        assert!(!err.contains(first_key), "{err}");
        assert_eq!(Saved::read(home.path()).unwrap().unwrap().key.secret(), first_key);

        // 7. Official OpenAI files were never modified, and removing official key leaves compatible intact.
        assert_eq!(std::fs::read_to_string(home.path().join(super::super::api_key::FILE)).unwrap(), official_key_json);
        assert_eq!(std::fs::read_to_string(home.path().join(super::super::oauth::FILE)).unwrap(), official_oauth_json);
        assert_eq!(std::fs::read_to_string(home.path().join(super::super::models::FILE)).unwrap(), official_models_json);
        assert!(super::super::api_key::Saved::remove(home.path()).unwrap());
        assert!(configured_in(home.path()).unwrap());

        // 8. Removing compatible config leaves official OAuth & models intact.
        assert!(Saved::remove(home.path()).unwrap());
        assert!(!configured_in(home.path()).unwrap());
        assert!(kept_in(home.path()).is_empty());
        assert_eq!(std::fs::read_to_string(home.path().join(super::super::oauth::FILE)).unwrap(), official_oauth_json);
        assert_eq!(std::fs::read_to_string(home.path().join(super::super::models::FILE)).unwrap(), official_models_json);
    }

    #[test]
    fn cancellation_stops_in_flight_model_fetch_and_keeps_previous_settings() {
        let home = tempfile::tempdir().unwrap();
        let initial_url = "https://example.com/v1";
        let initial = Saved {
            base_url: initial_url.into(),
            key: CompatibleKey::parse("kept-working-key".into()).unwrap(),
            models: vec![CompatibleModel { slug: "qwen/qwen3-coder:free".into(), display_name: "qwen/qwen3-coder:free".into(), window: Some(131_072) }],
        };
        initial.write(home.path()).unwrap();

        // A server that accepts the request and holds the stream silent until cancelled.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _headers: Vec<_> = BufReader::new(&mut sock).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
            accepted_tx.send(()).unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let home_path = home.path().to_owned();
        let worker = std::thread::spawn(move || connect_and_save_in(&home_path, &slow_url, "new-cancelled-key".into(), &stop_worker));

        accepted_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let cancelled_at = std::time::Instant::now();
        stop.store(true, Ordering::Relaxed);
        let outcome = worker.join().unwrap();
        assert_eq!(outcome, Err("stopped".into()));
        assert!(cancelled_at.elapsed() < Duration::from_secs(1));
        let _ = done_tx.send(());
        server.join().unwrap();

        // Previous working settings & catalog remain untouched.
        let kept = Saved::read(home.path()).unwrap().unwrap();
        assert_eq!(kept, initial);
    }

    #[test]
    fn a_test_never_reads_the_users_compatible_config() {
        const MARKER: &str = "fake-user-compatible-secret-marker";
        if std::env::var_os("COLLAB_TEST_COMPATIBLE_ISOLATION").is_some() {
            assert_eq!(configured(), Err("A test sets no collab home.".into()));
            assert!(kept().is_empty());
            assert!(changed_at().is_none());
            let own_home = tempfile::tempdir().unwrap();
            super::super::models::HOME.set(Some(own_home.path().to_owned()));
            assert_eq!(configured(), Ok(false));
            assert!(summary().unwrap().is_none());
            return;
        }
        let user_home = tempfile::tempdir().unwrap();
        std::fs::write(
            user_home.path().join(FILE),
            format!(r#"{{"base_url":"https://example.com/v1","key":"{MARKER}","models":[{{"slug":"m1","display_name":"m1"}}]}}"#),
        )
        .unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "harness::openai::compatible::tests::a_test_never_reads_the_users_compatible_config", "--nocapture"])
            .env("COLLAB_TEST_COMPATIBLE_ISOLATION", "1")
            .env("COLLAB_HOME", user_home.path())
            .env("OPENAI_API_KEY", MARKER)
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        assert!(!text.contains(MARKER), "{text}");
    }
}
