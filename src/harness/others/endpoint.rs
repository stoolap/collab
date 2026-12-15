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

//! The user's OpenAI-compatible endpoints, each by the name the user gives
//! it: its address, its secret key and its models, in a file of its own,
//! `others/<name>.json` in collab's home, its owner's alone. A member on
//! one is `others/<name>/<model>`. Nothing here reads or writes OpenAI's
//! files.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::harness::http;
use crate::platform::paths;

/// The model prefix of a member on an endpoint: `others/<name>/<model>`.
pub const PREFIX: &str = "others/";
/// What a screen or a message shows in place of a key.
pub const MASK: &str = "••••";
/// The window of a model whose endpoint reports none and the user set none.
pub const ASSUMED_WINDOW: u64 = 32_768;

/// The directory of the endpoint files in collab's home.
pub(crate) const DIR: &str = "others";
/// The file format this reads and writes.
const VERSION: u64 = 1;
const NAME_MAX: usize = 32;
const MODEL_ID_MAX: usize = 256;
/// A model's display name on screen, in characters.
const DISPLAY_MAX: usize = 80;
/// The most models kept from one list; the rest are left out.
const MODELS_MAX: usize = 1000;
/// The most bytes read of a model list or a probe's answer.
const BODY_MAX: usize = 8 << 20;
/// The most bytes read of an error's body.
const ERROR_BODY_MAX: usize = 64 << 10;
/// The most characters of an endpoint's own message shown to the user.
const MESSAGE_MAX: usize = 300;
const IDLE: Duration = Duration::from_secs(30);
/// The time a tool-call probe may take in all.
const PROBE_LIMIT: Duration = Duration::from_secs(15);
/// A saved key this long or longer is found wherever an endpoint echoes
/// it. A shorter one ("x", "ollama", a placeholder of a local server)
/// occurs inside ordinary words: it is found only where no letter or digit
/// touches it. Found, it is masked in a message, and a model's name that
/// holds it gives way to the model's id. A URL or a model id that holds a
/// key this long is refused; a shorter one there is a placeholder.
const MASK_MIN: usize = 8;

/// Whether `name` can name an endpoint: it is a file name and a model
/// prefix both.
pub fn valid_name(name: &str) -> Result<(), &'static str> {
    let chars = name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if name.len() > NAME_MAX || !chars || !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err("Use 1 to 32 characters: a-z, 0-9 and -. Start with a letter or a digit.");
    }
    if name == "others" {
        return Err("The name others is reserved. Use a different name.");
    }
    Ok(())
}

/// A name for the endpoint at `url`, from its host and not in `taken`:
/// `local` for this machine, the host's second-level label (`openrouter`
/// for `openrouter.ai`), else `endpoint`; `-2`, `-3`... when it is taken.
pub fn suggest_name(url: &str, taken: &[String]) -> String {
    let base = http::split(url.trim()).map_or_else(|_| "endpoint".to_owned(), |(_, _, host, _, _)| host_name(host));
    if !taken.contains(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|n| !taken.contains(n)).unwrap_or(base)
}

fn host_name(host: &str) -> String {
    if is_loopback_host(host) {
        return "local".to_owned();
    }
    if host.parse::<IpAddr>().is_ok() {
        return "endpoint".to_owned();
    }
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    let label = labels.len().checked_sub(2).map_or(labels.first().copied(), |i| labels.get(i).copied()).unwrap_or("");
    // room for a -2 suffix
    let name: String = label.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(NAME_MAX - 4).collect();
    let name = name.trim_matches('-');
    if valid_name(name).is_ok() { name.to_owned() } else { "endpoint".to_owned() }
}

/// Whether `id` can name a model in a request: visible ASCII, `/` and `:`
/// in it too (`qwen/qwen3-coder:free`).
pub fn valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MODEL_ID_MAX && id.bytes().all(|b| b.is_ascii_graphic())
}

/// The member model of `id` on endpoint `name`.
pub fn member_model(name: &str, id: &str) -> String {
    format!("{PREFIX}{name}/{id}")
}

/// What a member's use on endpoint `name` is kept under: "others/<name>".
pub fn provider(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The endpoint's name and the model's id in `others/<name>/<model>`; the
/// id keeps its own `/` and `:`.
pub fn split_model(model: &str) -> Option<(&str, &str)> {
    let (name, id) = model.strip_prefix(PREFIX)?.split_once('/')?;
    (valid_name(name).is_ok() && valid_model_id(id)).then_some((name, id))
}

/// The line that ends a member's turn when its endpoint has no file, or
/// one collab cannot read.
pub fn not_saved(name: &str) -> String {
    format!("{PREFIX}{name}: this endpoint is not saved. Add it in /login others.")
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

/// A secret API key for an endpoint.
/// Never include its value in `Debug`, logs, or user-facing errors.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Key(String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key([REDACTED])")
    }
}

impl Key {
    pub fn parse(key: String) -> Result<Self, &'static str> {
        let value = key.trim();
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter a valid API key.");
        }
        Ok(Self(if value.len() == key.len() { key } else { value.to_owned() }))
    }

    pub(in crate::harness::others) fn secret(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Key {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.0
    }
}

/// A model an endpoint lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// The id sent in `POST /chat/completions`.
    pub id: String,
    /// The name to show: the endpoint's, cleaned, else the id.
    pub name: String,
    /// The window the endpoint reports, in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// The window the user set, in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_set: Option<u64>,
    /// Whether the model calls tools: none until a probe or a member's
    /// turn finds out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
}

/// An endpoint's file, as it is written.
#[derive(Deserialize, Serialize)]
struct Stored {
    v: u64,
    url: String,
    key: Key,
    models: Vec<Model>,
}

/// A saved endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub name: String,
    pub url: String,
    pub key: Key,
    pub models: Vec<Model>,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("name", &self.name).field("url", &self.url).field("key", &"[REDACTED]").field("models", &self.models.len()).finish()
    }
}

fn path(home: &Path, name: &str) -> PathBuf {
    home.join(DIR).join(format!("{name}.json"))
}

impl Endpoint {
    /// The endpoint saved as `name`; none when it has no file. A file
    /// collab cannot read is an error that names the cause and no value
    /// in it.
    pub fn read(home: &Path, name: &str) -> Result<Option<Self>, String> {
        valid_name(name).map_err(|e| format!("{name}: {e}"))?;
        let bytes = match std::fs::read(path(home, name)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{name}: collab cannot read the endpoint's file: {e}")),
        };
        // serde's message can quote a value: the key, maybe
        let stored: Stored =
            serde_json::from_slice(&bytes).map_err(|e| format!("{name}: the endpoint's file is not valid (line {}, column {}).", e.line(), e.column()))?;
        if stored.v != VERSION {
            return Err(format!("{name}: the endpoint's file has version {}. This collab reads version {VERSION}.", stored.v));
        }
        let url = parse_base_url(&stored.url).map_err(|e| format!("{name}: {e}"))?;
        if stored.models.iter().any(|m| !valid_model_id(&m.id)) {
            return Err(format!("{name}: the endpoint's file has a model id that is not valid."));
        }
        Ok(Some(Self { name: name.to_owned(), url, key: stored.key, models: stored.models }))
    }

    /// Writes the file whole; `new`: only when there is none, so an endpoint
    /// another collab saved by the name meanwhile stays.
    fn write(&self, home: &Path, new: bool) -> Result<(), String> {
        let stored = Stored { v: VERSION, url: self.url.clone(), key: self.key.clone(), models: self.models.clone() };
        let (dir, file) = (home.join(DIR), format!("{}.json", self.name));
        let written = if new { paths::create_secret(&dir, &file, &stored) } else { paths::write_secret(&dir, &file, &stored) };
        written.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => taken(&self.name),
            _ => format!("{}: collab cannot save the endpoint: {e}", self.name),
        })
    }

    /// Model `id`'s window and whether it is assumed: the endpoint's own,
    /// else the one the user set, else `ASSUMED_WINDOW`.
    pub fn window(&self, id: &str) -> (u64, bool) {
        match self.models.iter().find(|m| m.id == id).and_then(|m| m.window.or(m.window_set)) {
            Some(w) => (w, false),
            None => (ASSUMED_WINDOW, true),
        }
    }
}

/// Every saved endpoint by name, each read alone: one collab cannot read
/// comes with its cause and leaves the others as they are.
pub fn list(home: &Path) -> Vec<(String, Result<Endpoint, String>)> {
    let Ok(dir) = std::fs::read_dir(home.join(DIR)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = dir
        .filter_map(Result::ok)
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".json")?.to_owned()))
        .filter(|name| valid_name(name).is_ok())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let read = Endpoint::read(home, &name).and_then(|e| e.ok_or_else(|| not_saved(&name)));
            (name, read)
        })
        .collect()
}

/// Checks the endpoint at `url` with `key` by its model list and saves it
/// as `name`. Another endpoint by that name is not replaced.
pub fn add(home: &Path, name: &str, url: &str, key: String, stop: &AtomicBool) -> Result<Endpoint, String> {
    valid_name(name)?;
    // asked first, so a name taken asks nothing; the write checks again
    if path(home, name).exists() {
        return Err(taken(name));
    }
    let key = Key::parse(key)?;
    let url = parse_base_url(url)?;
    // a short key in an address is a placeholder: "1" in 127.0.0.1
    if key.secret().len() >= MASK_MIN && url.contains(key.secret()) {
        return Err("The API base URL must not contain the API key.".to_owned());
    }
    let models = fetch_models(name, &url, &key, stop)?;
    let endpoint = Endpoint { name: name.to_owned(), url, key, models };
    if stop.load(Ordering::Acquire) {
        return Err(http::Error::Stopped.to_string());
    }
    endpoint.write(home, true)?;
    Ok(endpoint)
}

fn taken(name: &str) -> String {
    format!("{name}: an endpoint with this name is saved. Use a different name.")
}

/// Reads endpoint `name`'s model list again. A model kept keeps the window
/// the user set; its tool calls are found out again.
pub fn refresh(home: &Path, name: &str, stop: &AtomicBool) -> Result<Endpoint, String> {
    let before = Endpoint::read(home, name)?.ok_or_else(|| not_saved(name))?;
    let fresh = fetch_models(name, &before.url, &before.key, stop)?;
    update(home, name, |now| {
        if stop.load(Ordering::Acquire) {
            return Err(http::Error::Stopped.to_string());
        }
        if now.url != before.url || now.key != before.key {
            return Err(format!("{name}: the endpoint changed while its models were loading."));
        }
        let set = |id: &str| now.models.iter().find(|m| m.id == id).and_then(|m| m.window_set);
        now.models = fresh.into_iter().map(|m| Model { window_set: set(&m.id), ..m }).collect();
        Ok(())
    })
}

/// Removes endpoint `name`; false when it had no file.
pub fn remove(home: &Path, name: &str) -> Result<bool, String> {
    valid_name(name)?;
    match std::fs::remove_file(path(home, name)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{name}: collab cannot remove the endpoint: {e}")),
    }
}

/// Endpoint `name` read, changed by `change` and written back.
fn update(home: &Path, name: &str, change: impl FnOnce(&mut Endpoint) -> Result<(), String>) -> Result<Endpoint, String> {
    let mut endpoint = Endpoint::read(home, name)?.ok_or_else(|| not_saved(name))?;
    change(&mut endpoint)?;
    endpoint.write(home, false)?;
    Ok(endpoint)
}

fn model_mut<'a>(endpoint: &'a mut Endpoint, id: &str) -> Result<&'a mut Model, String> {
    let name = &endpoint.name;
    let missing = format!("{name}: the endpoint lists no model {id}.");
    endpoint.models.iter_mut().find(|m| m.id == id).ok_or(missing)
}

/// Keeps the window the user set for model `id`; none clears it.
pub fn set_window(home: &Path, name: &str, id: &str, window: Option<u64>) -> Result<Endpoint, String> {
    update(home, name, |e| {
        model_mut(e, id)?.window_set = window.filter(|&w| w > 0);
        Ok(())
    })
}

/// Keeps whether model `id` calls tools.
pub fn set_tools(home: &Path, name: &str, id: &str, tools: Option<bool>) -> Result<Endpoint, String> {
    update(home, name, |e| {
        model_mut(e, id)?.tools = tools;
        Ok(())
    })
}

/// Asks model `id` on endpoint `name` once to call a tool, and keeps the
/// answer on the model. True: it called one. False: it answered without
/// one, or the endpoint refused the tools as a member's turn reads it
/// (`chat::is_tool_rejection`). Any other failure keeps nothing and comes
/// back as its cause.
pub fn probe(home: &Path, name: &str, id: &str, stop: &AtomicBool) -> Result<bool, String> {
    let endpoint = Endpoint::read(home, name)?.ok_or_else(|| not_saved(name))?;
    let body = serde_json::json!({
        "model": id,
        "stream": false,
        "max_tokens": 32,
        "messages": [{"role": "user", "content": "Call the tool ping."}],
        "tools": [{"type": "function", "function": {"name": "ping", "parameters": {"type": "object", "properties": {}}}}],
    });
    let tools = probe_send(&endpoint, body.to_string().as_bytes(), stop)?;
    if stop.load(Ordering::Acquire) {
        return Err(http::Error::Stopped.to_string());
    }
    set_tools(home, name, id, Some(tools))?;
    Ok(tools)
}

fn probe_send(endpoint: &Endpoint, body: &[u8], stop: &AtomicBool) -> Result<bool, String> {
    let name = &endpoint.name;
    let bearer = format!("Bearer {}", endpoint.key.secret());
    let headers = [("Authorization", bearer.as_str()), ("User-Agent", http::USER_AGENT)];
    let url = format!("{}/chat/completions", endpoint.url);
    let until = Instant::now() + PROBE_LIMIT;
    let mut res = http::post_until(&url, &headers, body, &[], stop, PROBE_LIMIT, until).map_err(|e| failed(name, e, stop))?;
    let ok = (200..300).contains(&res.status);
    let text = res.text(if ok { BODY_MAX } else { ERROR_BODY_MAX }).map_err(|e| failed(name, e, stop))?;
    match res.status {
        _ if ok => probe_answer(&text).ok_or_else(|| format!("{name}: the endpoint's answer has no message and no tool call.")),
        status if super::chat::is_tool_rejection(status, &text) => Ok(false),
        status => Err(error_text(name, status, &text, endpoint.key.secret())),
    }
}

/// What a probe's answer proves: true, a message with tool calls, each a
/// function with a name; false, a message with text and no tool call.
/// Anything else (no message, an error in a 200, a call with no name)
/// proves nothing.
fn probe_answer(text: &str) -> Option<bool> {
    let answer: Value = serde_json::from_str(text).ok()?;
    let message = answer.pointer("/choices/0/message")?;
    match message.get("tool_calls") {
        Some(Value::Array(calls)) if !calls.is_empty() => {
            calls.iter().all(|c| c.pointer("/function/name").and_then(Value::as_str).is_some_and(|n| !n.is_empty())).then_some(true)
        }
        None | Some(Value::Null) | Some(Value::Array(_)) => {
            message.get("content").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()).then_some(false)
        }
        Some(_) => None,
    }
}

/// An HTTP failure as the user reads it.
fn failed(name: &str, err: http::Error, stop: &AtomicBool) -> String {
    match err {
        http::Error::Stopped => err.to_string(),
        _ if stop.load(Ordering::Relaxed) => http::Error::Stopped.to_string(),
        http::Error::Idle | http::Error::Late => format!("{name}: the endpoint did not answer in time."),
        err => format!("{name}: collab cannot connect to the endpoint: {err}"),
    }
}

/// An endpoint's error as the user reads it: `<name>: HTTP <status>:
/// <message>`, the message the endpoint's own (`error.message`, `error`,
/// `message` or `detail`, else the body), its keys masked, without control characters
/// and at most `MESSAGE_MAX` characters.
pub fn error_text(name: &str, status: u16, body: &str, secret: &str) -> String {
    let said = said(body, secret);
    if said.is_empty() { format!("{name}: HTTP {status}") } else { format!("{name}: HTTP {status}: {said}") }
}

/// An endpoint's own message in `body`, as [`error_text`] shows it.
pub fn said(body: &str, secret: &str) -> String {
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let error = v.get("error");
            let message = error.and_then(|e| e.get("message")).or(error).or_else(|| v.get("message")).or_else(|| v.get("detail"));
            message.and_then(Value::as_str).map(str::to_owned)
        })
        .unwrap_or_else(|| body.to_owned());
    clean(&mask(&said, secret), MESSAGE_MAX)
}

/// `text` with the saved key, a `Bearer` token and an `sk-`/`sk_` key masked.
fn mask(text: &str, secret: &str) -> String {
    let mut keyless = String::with_capacity(text.len());
    let mut copied = 0;
    for at in key_starts(text, secret) {
        keyless.push_str(&text[copied..at]);
        keyless.push_str(MASK);
        copied = at + secret.len();
    }
    keyless.push_str(&text[copied..]);
    let text = keyless;
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut in_word = false;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        if !in_word {
            if let Some(after) = rest.strip_prefix("Bearer ") {
                let n = after.find(char::is_whitespace).unwrap_or(after.len());
                if n > 0 {
                    out.push_str("Bearer ");
                    out.push_str(MASK);
                    at += "Bearer ".len() + n;
                    in_word = true;
                    continue;
                }
            }
            // a word: a sentence's full stop after it stays
            let n = rest.find(|c| !word(c)).unwrap_or(rest.len());
            let token = rest[..n].trim_end_matches('.');
            if rest.starts_with("sk-") || rest.starts_with("sk_") {
                at += token.len();
                out.push_str(MASK);
                in_word = true;
                continue;
            }
        }
        out.push(c);
        in_word = word(c);
        at += c.len_utf8();
    }
    out
}

/// `text` on one line: control characters as spaces, trimmed, at most
/// `max` characters, an ellipsis where it was cut.
fn clean(text: &str, max: usize) -> String {
    let mut out: String = text.trim().chars().map(|c| if c.is_control() { ' ' } else { c }).take(max + 1).collect();
    if out.chars().count() > max {
        out = out.chars().take(max - 1).collect();
        out.push('…');
    }
    out.trim().to_owned()
}

/// Whether the saved key shows in `text`, as [`key_starts`] finds it.
fn echoes(text: &str, secret: &str) -> bool {
    key_starts(text, secret).next().is_some()
}

/// Where the saved key `secret` starts in `text`: at each place when it is
/// `MASK_MIN` bytes or longer; a shorter one only where no letter or digit
/// touches it, so `x` in `xai` or `llama` in `llama3` is not the key.
fn key_starts<'a>(text: &'a str, secret: &'a str) -> impl Iterator<Item = usize> + 'a {
    let alone = move |at: usize| {
        let touches = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
        secret.len() >= MASK_MIN || !(touches(text[..at].chars().next_back()) || touches(text[at + secret.len()..].chars().next()))
    };
    (!secret.is_empty()).then(|| text.match_indices(secret).map(|(at, _)| at).filter(move |&at| alone(at))).into_iter().flatten()
}

fn fetch_models(name: &str, url: &str, key: &Key, stop: &AtomicBool) -> Result<Vec<Model>, String> {
    if stop.load(Ordering::Relaxed) {
        return Err(http::Error::Stopped.to_string());
    }
    let bearer = format!("Bearer {}", key.secret());
    let mut res = http::get(&format!("{url}/models"), &[("Authorization", &bearer)], stop, IDLE).map_err(|e| failed(name, e, stop))?;
    let ok = res.status == 200;
    let text = res.text(if ok { BODY_MAX } else { ERROR_BODY_MAX }).map_err(|e| failed(name, e, stop))?;
    if stop.load(Ordering::Relaxed) {
        return Err(http::Error::Stopped.to_string());
    }
    match res.status {
        _ if ok => parse_models(&text, key.secret()).map_err(|e| format!("{name}: {e}")),
        404 => Err(format!("{}. Check the address: it often ends with /v1.", error_text(name, 404, &text, key.secret()).trim_end_matches('.'))),
        status => Err(error_text(name, status, &text, key.secret())),
    }
}

/// The models of an OpenAI `GET /models` answer (`{"data": [...]}`), at
/// most `MODELS_MAX`; an entry without a usable id is left out. The window
/// comes from the fields that are known to carry it:
/// `context_length` and `top_provider.context_length` (OpenRouter's Model
/// schema), `max_model_len` (vLLM's `ModelCard`), `context_window` (Groq's
/// model object). OpenAI's own list has none.
pub fn parse_models(text: &str, secret: &str) -> Result<Vec<Model>, &'static str> {
    const NOT_VALID: &str = "the endpoint sent a model list that is not valid.";
    let root: Value = serde_json::from_str(text).map_err(|_| NOT_VALID)?;
    let entries = root.get("data").and_then(Value::as_array).ok_or(NOT_VALID)?;
    let mut models: Vec<Model> = Vec::new();
    for entry in entries.iter().filter_map(Value::as_object) {
        if models.len() == MODELS_MAX {
            break;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        // an id goes in each request as it is: one holding a real key makes
        // the list refused; a short key that is a whole id leaves it out,
        // and one that is only a part of it is a placeholder, no secret
        if secret.len() >= MASK_MIN && id.contains(secret) {
            return Err("the endpoint's model list shows the API key.");
        }
        if id == secret {
            continue;
        }
        // a name that shows the key is left out for the id, checked whole,
        // before a cut could leave a part of the key
        let shown = entry.get("name").and_then(Value::as_str).filter(|n| !echoes(n, secret)).map(|n| clean(n, DISPLAY_MAX)).filter(|n| !n.is_empty());
        if !valid_model_id(id) || models.iter().any(|m| m.id == id) {
            continue;
        }
        let window = ["context_length", "max_model_len", "context_window"]
            .iter()
            .find_map(|k| entry.get(*k).and_then(Value::as_u64))
            .or_else(|| entry.get("top_provider").and_then(|p| p.get("context_length")).and_then(Value::as_u64))
            .filter(|&w| w > 0);
        models.push(Model { id: id.to_owned(), name: shown.unwrap_or_else(|| id.to_owned()), window, window_set: None, tools: None });
    }
    if models.is_empty() {
        return Err("the endpoint lists no models collab can use.");
    }
    Ok(models)
}

#[cfg(test)]
mod tests;
