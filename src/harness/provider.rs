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

//! What the screen asks a provider, other than its sign-in: its models,
//! credential and API key, its usage, limits and prices, and its members'
//! windows. The screen names no provider's module.

use std::io;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};
use std::time::{Duration, Instant};

use super::notice::ErrorText;
use super::openai;
use super::sign_in::{Model, PastedAddress, SignInEvent};
pub use crate::openai_accounting::ApiLimits;
pub use crate::openai_accounting::Route;
pub use crate::openai_accounting::pricing::Estimate;
#[cfg(test)]
pub(crate) use crate::openai_accounting::pricing::Total;
use crate::runtime::hub::Hub;
use crate::runtime::member::{
    Limit,
    sign_in::{Need, Provider},
};
pub use openai::models::ApiModel;

mod quota;
pub(crate) use quota::{WeeklyQuota, read_weekly_quota};

impl super::Kind {
    /// Models that the external CLI lists. Call from a worker, not a frame.
    pub fn external_models(self, stop: &AtomicBool) -> Option<io::Result<Vec<String>>> {
        match self {
            Self::Antigravity => Some(antigravity_catalog(None, stop)),
            _ => None,
        }
    }

    /// An external provider's own sign-in status. Run off the UI thread.
    /// Its output can name the account: never pipe or log it.
    pub fn external_sign_in(self, stop: &AtomicBool) -> Option<io::Result<bool>> {
        match self {
            Self::Antigravity => Some(antigravity_sign_in(super::antigravity::PROGRAM, stop, Duration::from_secs(5))),
            _ => None,
        }
    }
}

pub(crate) fn antigravity_catalog(exe: Option<&std::ffi::OsStr>, stop: &AtomicBool) -> io::Result<Vec<String>> {
    let exe = exe.unwrap_or_else(|| std::ffi::OsStr::new(super::antigravity::PROGRAM));
    external_output(Command::new(exe).arg("models"), stop, Duration::from_secs(5))
        .and_then(|bytes| antigravity_models(&bytes, super::Kind::Antigravity.features().prefix))
}

/// Use the same status check when `doctor` has resolved the program's path.
pub(crate) fn antigravity_sign_in(exe: impl AsRef<std::ffi::OsStr>, stop: &AtomicBool, limit: Duration) -> io::Result<bool> {
    login_status(Command::new(exe).args(["login", "--status"]), stop, limit)
}

fn antigravity_models(bytes: &[u8], prefix: &str) -> io::Result<Vec<String>> {
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let mut models = Vec::new();
    for (id, _) in text.lines().filter_map(|line| line.split_once('\t')) {
        let id = id.trim();
        let base = id.rsplit_once('-').filter(|(_, level)| super::antigravity::EFFORTS.contains(level)).map_or(id, |(base, _)| base);
        if !base.is_empty() && base.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)) {
            let model = format!("{prefix}{base}");
            if !models.contains(&model) {
                models.push(model);
            }
        }
    }
    if models.is_empty() { Err(io::Error::other("provider listed no models")) } else { Ok(models) }
}

/// Read bounded stdout without waiting on the pipe on the calling thread.
/// Stop also ends the process group when a descendant holds stdout open.
pub fn external_output(cmd: &mut Command, stop: &AtomicBool, limit: Duration) -> io::Result<Vec<u8>> {
    external_output_until(cmd, || stop.load(Ordering::Acquire), limit)
}

/// `external_output` with a stop of the caller's own.
pub fn external_output_until(cmd: &mut Command, cancelled: impl Fn() -> bool, limit: Duration) -> io::Result<Vec<u8>> {
    use crate::platform::{capture::Capture, proc};
    const MAX: usize = 256 * 1024;
    if cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let mut child = proc::spawn_tied(cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()))?;
    let pid = child.id();
    let capture = child.stdout.take().ok_or_else(|| io::Error::other("missing command stdout")).and_then(|pipe| Capture::start(pipe, MAX));
    let started = Instant::now();
    let result = capture.as_ref().map_err(|e| io::Error::other(e.to_string())).and_then(|capture| {
        loop {
            if cancelled() {
                break Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if started.elapsed() >= limit {
                break Err(io::Error::new(io::ErrorKind::TimedOut, "provider query did not finish"));
            }
            if let Some(status) = child.try_wait()?
                && (!status.success() || capture.is_finished())
            {
                break if status.success() { Ok(()) } else { Err(io::Error::other("provider query failed")) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    if result.is_err() {
        let _ = proc::kill_group(pid);
        let _ = child.kill();
        let _ = child.wait();
    }
    proc::ended(pid);
    let captured = capture.and_then(Capture::finish);
    let output = result.and(captured)?;
    if output.more != 0 {
        return Err(io::Error::other("provider output is too large"));
    }
    Ok(output.kept)
}

fn login_status(cmd: &mut Command, stop: &AtomicBool, limit: Duration) -> io::Result<bool> {
    let cancelled = || stop.load(Ordering::Acquire);
    if cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let mut child = crate::platform::proc::spawn_tied(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()))?;
    let pid = child.id();
    let started = Instant::now();
    let result = loop {
        if cancelled() {
            break Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if started.elapsed() >= limit {
            break Err(io::Error::new(io::ErrorKind::TimedOut, "provider sign-in status did not finish"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => break Err(e),
        }
    };
    if result.is_err() {
        let _ = crate::platform::proc::kill_group(pid);
        let _ = child.kill();
        let _ = child.wait();
    }
    crate::platform::proc::ended(pid);
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn antigravity_catalog_keeps_one_row_per_model() {
        let fixture = include_bytes!("../../tests/fixtures/agy-models.tsv");
        assert_eq!(antigravity_models(fixture, "google/").unwrap(), ["google/gemini-4-hydrogen", "google/fixture-pro"]);
        assert!(antigravity_models(b"usage: agy models\n", "google/").is_err());
    }

    #[test]
    fn external_catalog_obeys_stop_and_timeout() {
        let stop = AtomicBool::new(true);
        let limit = Duration::from_secs(5);
        assert_eq!(external_output(&mut Command::new("should-not-spawn"), &stop, limit).unwrap_err().kind(), io::ErrorKind::Interrupted);
        stop.store(false, Ordering::Release);
        assert_eq!(external_output(Command::new("sh").args(["-c", "printf 'model' "]), &stop, limit).unwrap(), b"model");
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| external_output(Command::new("sh").args(["-c", "touch running; exec sleep 60"]).current_dir(dir.path()), &stop, limit));
            let until = Instant::now() + limit;
            while !dir.path().join("running").is_file() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Release);
            assert_eq!(worker.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
        });
        stop.store(false, Ordering::Release);
        assert_eq!(
            external_output(Command::new("sh").args(["-c", "exec sleep 60"]), &stop, Duration::from_millis(50)).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn antigravity_sign_in_status_uses_the_exit_code_and_obeys_stop() {
        let stop = AtomicBool::new(false);
        let limit = Duration::from_secs(5);
        for (code, signed_in) in [(0, true), (1, false)] {
            let fake = format!("printf 'fake account, do not read'; printf 'fake detail' >&2; exit {code}");
            assert_eq!(login_status(Command::new("sh").args(["-c", &fake]), &stop, limit).unwrap(), signed_in);
        }
        stop.store(true, Ordering::Release);
        assert_eq!(login_status(&mut Command::new("should-not-spawn"), &stop, limit).unwrap_err().kind(), io::ErrorKind::Interrupted);
        stop.store(false, Ordering::Release);
        let dir = tempfile::tempdir().unwrap();
        let running = dir.path().join("running");
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| login_status(Command::new("sh").args(["-c", "touch running; exec sleep 30"]).current_dir(dir.path()), &stop, limit));
            let until = Instant::now() + limit;
            while !running.is_file() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Release);
            assert_eq!(worker.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
        });
    }
}

/// The credential a provider's members would use now.
pub enum Access {
    /// The plan's sign-in, which allows the plan's use.
    Plan,
    /// An API key, and the models it lists: None when it cannot list them.
    Api(Option<Vec<String>>),
    /// No sign-in and no API key.
    Missing,
    /// A credential that cannot be used.
    Unavailable,
}

impl Provider {
    /// The credential its members would use now. Reads local state.
    pub fn access(self) -> Access {
        match self {
            Self::Codex => match openai::auth::credential() {
                Ok(openai::auth::Credential::Plan(plan)) if plan.allows_plan() => Access::Plan,
                Ok(openai::auth::Credential::Api { models, .. }) => Access::Api(models),
                Err(error) if error.need() == Need::Missing => Access::Missing,
                _ => Access::Unavailable,
            },
        }
    }

    /// The models its API key lists, known ones first: None when its members
    /// use the plan, or no API key.
    pub fn api_catalog(self) -> Option<Vec<String>> {
        match self {
            Self::Codex => openai::auth::api_catalog(),
        }
    }

    /// The API models `ids` offers, known ones first with their windows;
    /// with no `ids`, the models collab knows.
    pub fn api_models(self, ids: Option<&[String]>) -> Vec<ApiModel<'_>> {
        match self {
            Self::Codex => openai::models::api_models(ids),
        }
    }

    /// The member model that runs on its model `slug`.
    pub fn member_model(self, slug: &str) -> String {
        match self {
            Self::Codex => format!("{}{slug}", openai::member::FEATURES.prefix),
        }
    }

    /// Its model's slug in the member model `model`: None when `model` is
    /// not one of its own.
    pub fn model_slug(self, model: &str) -> Option<&str> {
        match self {
            Self::Codex => model.strip_prefix(openai::member::FEATURES.prefix),
        }
    }

    /// Whether collab does not know the context window of its API model in
    /// the member model `model`.
    pub fn api_window_unknown(self, model: &str) -> bool {
        self.model_slug(model).is_some_and(|slug| match self {
            Self::Codex => openai::models::api_model(slug).0.is_none(),
        })
    }

    /// Chooses its members' route from the kept credential, and tells `hub`.
    pub fn settle_route(self, hub: &Arc<Hub>) {
        match self {
            Self::Codex => {
                let _ = openai::auth::effective(Some(hub));
            }
        }
    }

    /// When its saved API key last changed, and its size: None with none.
    pub fn key_changed_at(self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Self::Codex => openai::api_key::changed_at(),
        }
    }

    pub fn key_configured(self) -> Result<bool, String> {
        match self {
            Self::Codex => openai::api_key::configured(),
        }
    }

    /// Checks the API key `input` and saves it; what came of it. Run off the
    /// UI thread, until stop. No error includes `input`.
    pub fn save_key(self, input: String, stop: &AtomicBool) -> Result<String, ErrorText> {
        match self {
            Self::Codex => openai::api_key::save_here(input, stop),
        }
    }

    /// Removes its saved API key; what came of it.
    pub fn remove_key(self) -> Result<String, String> {
        match self {
            Self::Codex => openai::api_key::remove_here(),
        }
    }

    /// The source of the API key its members go on with after a sign-out:
    /// None when they stop.
    pub fn key_after_sign_out(self) -> Option<&'static str> {
        match self {
            Self::Codex => openai::auth::key_after_sign_out(),
        }
    }

    /// The context window of the member model `model` on `route`: 0 when
    /// unknown.
    pub fn window(self, model: &str, route: Route) -> u64 {
        match self {
            Self::Codex => openai::member::window(model, route),
        }
    }

    /// The tokens a context holds when it is compacted, for `window` on
    /// `route`.
    pub fn compact_at(self, window: Option<u64>, route: Route) -> u64 {
        match self {
            Self::Codex => openai::turn::compact_at(window, route),
        }
    }

    /// The tokens a session's kept prompt takes, estimated: its system
    /// prompt, AGENTS.md, skill list and tools.
    pub fn prompt_tokens(self, instructions: &str, tools: Option<String>) -> [u64; 4] {
        match self {
            Self::Codex => openai::member::prompt_tokens(instructions, tools),
        }
    }

    /// A new name for session `from`, unique to now, to put its rows aside.
    pub fn aside_session(self, from: &str) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        match self {
            Self::Codex => format!("{from}~{}{nanos:x}", crate::model_names::OPENAI_SESSION),
        }
    }

    /// The plan's usage page: its label and its address.
    pub const fn manage_usage(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => (openai::MANAGE_USAGE_LABEL, openai::MANAGE_USAGE),
        }
    }

    /// The window of a usage limit its members' answers said, as
    /// "five_hour": None when `name` is not one of its limits.
    pub fn usage_window(self, name: &str) -> Option<&str> {
        match self {
            Self::Codex => name.strip_prefix(openai::responses::LIMIT),
        }
    }

    /// The kept sign-in's account and email, from one read. Neither is
    /// written anywhere.
    pub fn account_and_email(self) -> (Option<String>, Option<String>) {
        match self {
            Self::Codex => openai::oauth::account_and_email(),
        }
    }

    /// The plan's limits now, for /spend, asked of `program` until `wait`:
    /// None when `program`'s account is not the one signed in as `email`.
    /// `stop` ends it (Interrupted). Run off the UI thread.
    pub fn read_limits(self, program: &str, email: &str, stop: &AtomicBool, wait: Duration) -> io::Result<Option<Vec<Limit>>> {
        match self {
            Self::Codex => openai::limits::read_limits(program, email, stop, wait),
        }
    }
}
impl Provider {
    pub const ALL: [Self; 1] = [Self::Codex];

    /// The account behind the group's shared sign-in, usage and API key.
    pub const fn group_account() -> Self {
        Self::Codex
    }

    /// The provider of a stored id, as `id` gives it.
    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// The provider the person typed in /login or /logout, as `command` gives it.
    pub fn typed(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.command() == name)
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
        }
    }

    /// The name /login and `collab login` show the person. `id` stays the
    /// stored and key name.
    pub const fn command(self) -> &'static str {
        match self {
            Self::Codex => "openai",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT plan",
        }
    }

    /// The account's name in the sign-in window's words.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT",
        }
    }

    pub const fn button(self) -> &'static str {
        match self {
            Self::Codex => "Continue with ChatGPT",
        }
    }

    pub fn for_model(model: &str) -> Option<Self> {
        match super::Kind::of(Some(model)) {
            super::Kind::Wrapper => Some(Self::Codex),
            kind => Self::for_kind(kind),
        }
    }

    pub const fn for_kind(kind: super::Kind) -> Option<Self> {
        match kind {
            super::Kind::OpenAi => Some(Self::Codex),
            _ => None,
        }
    }

    pub fn sign_in_cli(self, out: &mut dyn std::io::Write, browser: bool, stop: &AtomicBool) -> Result<(), String> {
        match self {
            Self::Codex => openai::oauth::sign_in(out, browser, stop),
        }
    }

    pub fn sign_out_cli(self, out: &mut dyn std::io::Write, stop: &AtomicBool) -> Result<(), String> {
        match self {
            Self::Codex => openai::oauth::sign_out(out, stop),
        }
    }

    /// A late paste must not send a sign-in return address to a member.
    pub fn is_return_address(text: &str) -> bool {
        text.contains('?') && PastedAddress::callback_start(text).is_some()
    }

    pub fn in_error(error: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| match p {
            Self::Codex => error.contains("`collab login codex`") || error.contains("`collab login openai`"),
        })
    }

    /// Read local state only. This does not refresh the sign-in.
    pub fn ready(self) -> Result<bool, String> {
        match self {
            Self::Codex if openai::auth::token_given() => Ok(true),
            Self::Codex => openai::oauth::plan_allowed(),
        }
    }

    /// The person signed out, and did not sign in since, or never signed
    /// in: its members wait, and no wake opens a sign-in window.
    /// Reads local state.
    pub fn signed_out(self) -> bool {
        match self {
            Self::Codex => !openai::auth::token_given() && openai::oauth::signed_out().unwrap_or(false),
        }
    }

    /// Whether explicit sign-out can change the kept state. Reads local state.
    pub fn can_sign_out(self) -> Result<bool, String> {
        match self {
            Self::Codex => openai::oauth::can_sign_out(),
        }
    }

    /// Whose its kept sign-in is, the same across a refresh; None when it
    /// keeps none. Reads local state.
    pub fn account(self) -> Option<String> {
        match self {
            Self::Codex => openai::oauth::account(),
        }
    }

    /// When its kept sign-in last changed, and its size: `signed_out`
    /// reads it again only then. None when it keeps none.
    pub fn changed_at(self) -> Option<(std::time::SystemTime, u64)> {
        match self {
            Self::Codex => openai::oauth::changed_at(),
        }
    }

    /// Signs out, as `collab logout <id>` does; what came of it. Run off
    /// the UI thread: it asks the provider to end the sign-in, until stop.
    pub fn sign_out(self, stop: &AtomicBool) -> Result<String, String> {
        match self {
            Self::Codex => openai::oauth::sign_out_here(stop).map(str::to_owned),
        }
    }

    pub fn models(self) -> Arc<[Model]> {
        match self {
            Self::Codex => openai::models::kept(),
        }
    }

    /// The plan's default of `list`, one of its `models`: the first start
    /// offers it, and a member moved off a model the plan has no more goes
    /// on it. None: the list does not say it.
    pub fn default_of(self, list: &[Model]) -> Option<&Model> {
        match self {
            Self::Codex => openai::models::default_of(list),
        }
    }

    /// Read and keep the models for the current sign-in. The caller owns
    /// cancellation and starts this only after an explicit user action.
    pub fn refresh_models(self, stop: &AtomicBool) -> Result<Arc<[Model]>, ErrorText> {
        match self {
            Self::Codex => {
                let (url, mut login) = openai::auth::login()?;
                openai::models::refresh(&url, &mut *login, stop)
            }
        }
    }

    /// Run off the UI thread. The UI owns the paste channel and sets stop
    /// when the user cancels. Open only the URL from `SignInEvent::Address`.
    pub fn sign_in(self, paste: &Receiver<String>, stop: &AtomicBool, fetch_models: bool, show: impl FnMut(SignInEvent<'_>)) -> Result<String, ErrorText> {
        match self {
            Self::Codex => openai::oauth::interactive(paste, stop, fetch_models, show),
        }
    }

    /// Open the provider's sign-in address off the UI thread.
    pub fn open(self, url: &str, stop: &AtomicBool) -> bool {
        match self {
            Self::Codex => openai::oauth::open(url, stop),
        }
    }
}
