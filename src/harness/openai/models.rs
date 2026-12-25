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

//! The models an OpenAI member can run: the list the service
//! gives the signed-in account (GET /models, codex-rs's `ModelsResponse`),
//! kept in collab's home for the pickers. It is read only when
//! `collab login openai` ends and when an OpenAI member starts, never on its
//! own: no request goes to the account unasked.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::auth::{Login, Route};
use crate::harness::notice::{Action, Detail, ErrorText, Notice, UNKNOWN_CODE};
use crate::harness::{NoSpeed, Speed};
use crate::http;
use crate::openai_accounting::{Tier, pricing::multiplier};

/// The kept list, in collab's home: a cache, removed at sign-out.
pub(crate) const FILE: &str = "codex-models.json";
/// The most of the service's answer read: it is near 1 MB of prompts.
const MAX: usize = 8 << 20;
/// How long the service may stay silent.
const IDLE: Duration = Duration::from_secs(30);

/// A model the account lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// The name a request's `model` field carries.
    pub slug: String,
    /// The name the screens show.
    pub display_name: String,
    /// Its context window in tokens, when the service says it.
    pub window: Option<u64>,
    /// Its place in the plan's order, lowest first, as codex-rs sorts the
    /// list (models-manager `build_available_models`). None: a list kept
    /// before collab read it.
    #[serde(default)]
    pub priority: Option<i32>,
    /// The ids of the service tiers the plan offers for it, as a request's
    /// `service_tier` names them. None: a list kept before collab read them.
    #[serde(default)]
    pub tiers: Option<Vec<String>>,
    /// The list says it takes an effort change as an item of the
    /// conversation. Kept as listed; no request goes by it
    /// (`takes_effort_updates`). None: a list kept before collab read this
    /// field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_updates: Option<bool>,
}

/// The efforts a request can name, in codex's words.
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `effort` as a known level.
pub(super) fn level(effort: &str) -> Option<&'static str> {
    LEVELS.into_iter().find(|level| *level == effort)
}

/// The models that take `configuration_update` on the billed API, whose
/// listing does not say: codex's bundled list
/// (codex-rs models-manager/models.json at 3d86e43b), which it uses for
/// an API key too.
const API_EFFORT_UPDATES: [&str; 6] = ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-astra", "gpt-6.1-sol", "gpt-6.1-terra"];

/// Whether model `slug` takes an effort change as an item of the
/// conversation (`configuration_update`), which keeps the prompt cache.
/// Never on the plan, whatever its list says: the list is that of codex's
/// own endpoint, and the one collab uses refuses such a request with
/// `subscription_sharing_unsupported_capability`
/// (developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery).
pub(super) fn takes_effort_updates(slug: &str, route: Route) -> bool {
    route == Route::Api && API_EFFORT_UPDATES.contains(&slug)
}

/// A request's `service_tier` for `speed`, as codex sends it
/// (codex-rs protocol/src/config_types.rs at cc8ab2ea).
pub(super) fn service_tier(speed: Speed) -> &'static str {
    match speed {
        Speed::Fast => "priority",
        Speed::Ultrafast => "ultrafast",
    }
}

/// `Features::speed`: the plan's by its models list, as codex sends only a
/// tier listed there; the API's by the prices known.
pub(super) fn speed(model: &str, speed: Speed, api: bool, _context: u64) -> Result<String, NoSpeed> {
    let name = speed.name();
    if api {
        let tier = Tier::named(service_tier(speed)).sent_at(chrono::Utc::now());
        return match multiplier(model, tier) {
            Some(times) => Ok(format!("{name} requests cost {times} times the standard API price")),
            None => Err(NoSpeed::No(format!("Collab knows no {name} price for {model} on the API. Switch to another model with /model first."))),
        };
    }
    let list = kept();
    let Some(tiers) = list.iter().find(|m| m.slug == model).and_then(|m| m.tiers.as_ref()) else {
        return Err(NoSpeed::Unknown(format!(
            "Collab does not know yet if the ChatGPT plan has {name} mode for {model}. An OpenAI member reads the plan's list when it starts: send it a message, then try again."
        )));
    };
    if tiers.iter().any(|t| t == service_tier(speed)) {
        // the list's own words for a fast tier: "2x speed, increased usage"
        Ok(format!("{name} turns can use more of the ChatGPT plan's limits"))
    } else {
        Err(NoSpeed::No(format!("The ChatGPT plan lists no {name} mode for {model}. Switch to another model with /model first.")))
    }
}

/// A model on the billed API. The API's listing does not include these
/// attributes; an unlisted model ID must not inherit another model's window.
#[derive(Debug, PartialEq, Eq)]
pub struct ApiModel<'a> {
    pub slug: &'a str,
    pub window: Option<u64>,
    pub effort: Option<&'static str>,
}

// See developers.openai.com/api/docs/models/gpt-5.4-mini.md and
// developers.openai.com/api/docs/models/gpt-5.4.md for the context windows
// and supported efforts. The order and medium effort are Collab defaults;
// the API defaults to none for both. The window is not the input limit.
// developers.openai.com/api/docs/models/gpt-6.2-astra.md and
// developers.openai.com/api/docs/models/gpt-6.2-sol.md give the window but
// list no efforts, so these send none and the service picks.
// Do not use metadata from the ChatGPT catalog for the billed API.
const API_MODELS: [(&str, u64, Option<&str>); 4] =
    [("gpt-5.4-mini", 400_000, Some("medium")), ("gpt-5.4", 1_050_000, Some("medium")), ("gpt-6.2-astra", 1_050_000, None), ("gpt-6.2-sol", 1_050_000, None)];

/// Give known models priority without dropping IDs that have no metadata.
/// With no API listing (for example after a 403), suggest the local
/// defaults. The API key might not have access to them.
pub fn api_models(ids: Option<&[String]>) -> Vec<ApiModel<'_>> {
    let known = API_MODELS.iter().filter(|(slug, ..)| ids.is_none_or(|ids| ids.iter().any(|id| id == slug))).map(|&(slug, window, effort)| ApiModel {
        slug,
        window: Some(window),
        effort,
    });
    let unknown =
        ids.unwrap_or_default().iter().filter(|id| !API_MODELS.iter().any(|(slug, ..)| id == slug)).map(|slug| ApiModel { slug, window: None, effort: None });
    known.chain(unknown).collect()
}

pub(crate) fn api_model(slug: &str) -> (Option<u64>, Option<&'static str>) {
    API_MODELS.iter().find(|(id, ..)| *id == slug).map_or((None, None), |&(_, window, effort)| (Some(window), effort))
}

/// A model as the service lists it: the fields read, the rest ignored.
#[derive(Deserialize)]
struct Listed {
    slug: String,
    #[serde(default)]
    display_name: String,
    visibility: Option<String>,
    context_window: Option<u64>,
    max_context_window: Option<u64>,
    priority: Option<i32>,
    service_tiers: Option<Vec<ListedTier>>,
    supports_reasoning_effort_updates: Option<bool>,
}

#[derive(Deserialize)]
struct ListedTier {
    id: String,
}

/// The plan's default model: the first of the list in its order, as
/// codex-rs marks it (`mark_default_by_picker_visibility`), a slug first
/// on a tie. The first start's picker offers it, and a member moved off
/// a model the plan has no more goes on it. None: no list, or one kept
/// without the order, which decides nothing.
pub fn default_of(list: &[Model]) -> Option<&Model> {
    if list.iter().any(|m| m.priority.is_none()) {
        return None;
    }
    list.iter().min_by(|a, b| (a.priority, &a.slug).cmp(&(b.priority, &b.slug)))
}

#[derive(Deserialize)]
struct Listing {
    models: Vec<Listed>,
}

/// The models of the service's answer `text` that a picker shows:
/// visibility "list"; one with none is not shown.
fn parse(text: &str) -> serde_json::Result<Vec<Model>> {
    let all: Listing = serde_json::from_str(text)?;
    Ok(all
        .models
        .into_iter()
        .filter(|m| m.visibility.as_deref() == Some("list"))
        .map(|m| Model {
            display_name: if m.display_name.is_empty() { m.slug.clone() } else { m.display_name },
            window: m.context_window.or(m.max_context_window),
            priority: m.priority,
            tiers: m.service_tiers.map(|tiers| tiers.into_iter().map(|t| t.id).collect()),
            effort_updates: Some(m.supports_reasoning_effort_updates.unwrap_or(false)),
            slug: m.slug,
        })
        .collect())
}

/// What to do about a failure that names no cause.
pub(super) const REPORT: &str = "Try again. If it repeats, copy the details for a report.";
/// Collab's own name in a detail for an answer it cannot read as a list.
pub(super) const LIST_FORMAT: &str = "model_list_format";

/// The code of a refusal as `known` names it. Nothing else of the body is
/// read, and a code `known` does not name is not repeated.
pub(super) fn refusal_code(res: &mut http::Response<'_>, known: impl Fn(&str) -> Option<&'static str>) -> Result<Option<&'static str>, http::Error> {
    #[derive(Deserialize)]
    struct Refusal {
        error: Coded,
    }
    #[derive(Deserialize)]
    struct Coded {
        code: String,
    }
    let body = match res.text(8 * 1024) {
        Err(http::Error::Stopped) => return Err(http::Error::Stopped),
        body => body.unwrap_or_default(),
    };
    Ok(serde_json::from_str::<Refusal>(&body).ok().map(|refusal| known(&refusal.error.code).unwrap_or(UNKNOWN_CODE)))
}

/// A list request that got no answer. The error's own words can hold text
/// of the answer, so none is shown.
pub(super) fn unanswered(title: &'static str, stage: &'static str, error: http::Error) -> ErrorText {
    let next = match error {
        http::Error::Stopped => return error.to_string().into(),
        http::Error::Io(_) | http::Error::Idle | http::Error::Late => "Check your connection, then try again.",
        _ => REPORT,
    };
    Notice::new(title, next, Detail { stage, status: None, code: None }, Some(Action::TryAgain)).into()
}

const STAGE: &str = "model list";
const NOT_LOADED: &str = "Collab could not load the model list";

/// Why the service did not give the plan's list.
fn refused(status: u16, code: Option<&'static str>) -> ErrorText {
    let (title, next, action) = code.and_then(super::responses::plan_notice).unwrap_or(match status {
        401 => ("OpenAI could not verify this ChatGPT sign-in", "Sign in with ChatGPT again.", Some(Action::SignInAgain)),
        403 => ("OpenAI denied access to the ChatGPT model list", "Check what the account and workspace can use, or use an API key (billed separately).", None),
        _ => (NOT_LOADED, REPORT, Some(Action::TryAgain)),
    });
    Notice::new(title, next, Detail { stage: STAGE, status: Some(status), code }, action).into()
}

/// Reads the list from the service at `url` with `login`'s token, once,
/// and keeps it. A failure keeps the old list: no request is tried again.
pub fn refresh(url: &str, login: &mut dyn Login, stop: &AtomicBool) -> Result<Arc<[Model]>, ErrorText> {
    let home = crate::platform::paths::collab_home().map_err(|e| format!("OpenAI: no home for collab: {e}"))?;
    refresh_in(&home, url, login, stop)
}

/// `refresh`, the list kept in `home`: only while the sign-in it was read
/// with stays (a sign-out meanwhile removes it, and it is not made again).
pub(super) fn refresh_in(home: &Path, url: &str, login: &mut dyn Login, stop: &AtomicBool) -> Result<Arc<[Model]>, ErrorText> {
    let token = login.access(stop)?;
    let bearer = format!("Bearer {token}");
    let fail = |e: http::Error| unanswered(NOT_LOADED, STAGE, e);
    let mut res = http::get(&format!("{url}/models"), &[("Authorization", &bearer)], stop, IDLE).map_err(fail)?;
    if res.status != 200 {
        let code = refusal_code(&mut res, super::responses::plan_refusal).map_err(fail)?;
        return Err(refused(res.status, code));
    }
    let list: Arc<[Model]> = parse(&res.text(MAX).map_err(fail)?).map_err(|_| refused(res.status, Some(LIST_FORMAT)))?.into();
    // written whole or not at all
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(home)?;
        let mut tmp = tempfile::NamedTempFile::new_in(home)?;
        serde_json::to_writer(&mut tmp, &*list).map_err(std::io::Error::from)?;
        crate::platform::paths::replace_kept(tmp, &home.join(FILE))
    };
    login.keep(stop, &mut || write().map_err(|e| format!("{FILE}: {e}")))?;
    Ok(list)
}

#[cfg(test)]
thread_local! {
    /// A test's own collab home for `kept`: the tests share one environment.
    /// With none set, a test sees no list: the user's own never reaches it.
    pub(crate) static HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The kept list, read again only when its file changed; empty with no
/// file: never listed, or signed out.
pub fn kept() -> Arc<[Model]> {
    #[cfg(test)]
    let home = HOME.with_borrow(Clone::clone);
    #[cfg(not(test))]
    let home = crate::platform::paths::collab_home().ok();
    home.map_or_else(|| Arc::from([]), |h| kept_at(&h.join(FILE)))
}

fn kept_at(path: &Path) -> Arc<[Model]> {
    /// The file read last, as it was then, and its list.
    type Read = (PathBuf, SystemTime, Arc<[Model]>);
    static KEPT: Mutex<Option<Read>> = Mutex::new(None);
    let Ok(at) = std::fs::metadata(path).and_then(|m| m.modified()) else { return Arc::from([]) };
    let mut k = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((p, t, list)) = &*k
        && p == path
        && *t == at
    {
        return list.clone();
    }
    let list: Arc<[Model]> = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Vec<Model>>(&b).ok()).unwrap_or_default().into();
    *k = Some((path.to_owned(), at, list.clone()));
    list
}

/// The kept models as the pickers take them: each slug and display name.
pub fn listed() -> Vec<(String, String)> {
    kept().iter().map(|m| (m.slug.clone(), m.display_name.clone())).collect()
}

/// Model `slug`'s context window, as the kept list says.
pub fn window(slug: &str) -> Option<u64> {
    kept().iter().find(|m| m.slug == slug).and_then(|m| m.window)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn api_model_list_uses_known_metadata_without_hiding_unknown_ids() {
        let ids = ["another-model".to_owned(), "gpt-6.2-sol".to_owned(), "gpt-5.4".to_owned(), "gpt-5.4-mini".to_owned()];
        let list = api_models(Some(&ids));
        assert_eq!(list.iter().map(|m| m.slug).collect::<Vec<_>>(), ["gpt-5.4-mini", "gpt-5.4", "gpt-6.2-sol", "another-model"]);
        assert_eq!((list[0].window, list[0].effort), (Some(400_000), Some("medium")));
        assert_eq!((list[1].window, list[1].effort), (Some(1_050_000), Some("medium")));
        // its page lists no effort: none is sent, as before its window was known
        assert_eq!((list[2].window, list[2].effort), (Some(1_050_000), None));
        assert_eq!((list[3].window, list[3].effort), (None, None));
        assert_eq!(api_models(None).iter().map(|m| m.slug).collect::<Vec<_>>(), ["gpt-5.4-mini", "gpt-5.4", "gpt-6.2-astra", "gpt-6.2-sol"]);
        assert_eq!(api_model("gpt-6.2-astra"), (Some(1_050_000), None));
        assert_eq!(api_model("gpt-6.2"), (None, None));
        assert!(api_models(Some(&[])).is_empty());
    }

    #[test]
    fn only_listed_models_are_shown_with_their_window() {
        let text = serde_json::json!({"models": [
            {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list", "context_window": 500000, "max_context_window": 872000, "shell_type": "x",
             "service_tiers": [{"id": "priority", "name": "Fast", "description": "2x speed, increased usage"}],
             "supports_reasoning_effort_updates": true},
            {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide", "context_window": 1},
            {"slug": "gpt-none", "display_name": "None", "visibility": "none"},
            {"slug": "gpt-unsaid", "display_name": "Unsaid"},
            {"slug": "gpt-max", "visibility": "list", "max_context_window": 9},
        ]})
        .to_string();
        let ms = parse(&text).unwrap();
        assert_eq!(
            ms,
            [
                Model {
                    slug: "gpt-6.2-sol".into(),
                    display_name: "GPT-6.2 Sol".into(),
                    window: Some(500_000),
                    priority: None,
                    tiers: Some(vec!["priority".into()]),
                    effort_updates: Some(true),
                },
                Model { slug: "gpt-max".into(), display_name: "gpt-max".into(), window: Some(9), priority: None, tiers: None, effort_updates: Some(false) },
            ]
        );
        assert!(parse("[]").is_err() && parse(r#"{"models": 1}"#).is_err());
    }

    #[test]
    fn a_listed_model_is_accepted_and_no_other() {
        fn one() -> Vec<(String, String)> {
            vec![("gpt-x".into(), "X".into())]
        }
        let f = crate::harness::Features { listed: Some(one), ..super::super::member::FEATURES };
        assert!(f.accepts("openai/gpt-x") && !f.accepts("openai/gpt-y") && !f.accepts("openai/"));
    }

    /// Pilot A's record in codex-rs's `ModelsResponse` envelope, with
    /// the fields it did not keep: `display_name` from the slug, and
    /// `visibility` "list" but for astra, "hide".
    fn listing() -> String {
        let record: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../../tests/fixtures/openai_models.json")).unwrap();
        let models: Vec<_> = record
            .into_iter()
            .map(|mut m| {
                let slug = m["slug"].as_str().unwrap().to_owned();
                m["display_name"] = slug.to_uppercase().into();
                m["visibility"] = if slug == "gpt-6.2-astra" { "hide" } else { "list" }.into();
                m
            })
            .collect();
        serde_json::json!({ "models": models }).to_string()
    }

    /// A fake service answering one request with `status` and `body`; the
    /// request's head comes on the receiver.
    fn serve(status: u16, body: String) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            while r.read_line(&mut head).unwrap() > 2 && !head.ends_with("\r\n\r\n") {}
            tx.send(head).unwrap();
            write!(s, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        (url, rx)
    }

    #[test]
    fn the_list_is_read_once_kept_and_gives_the_window() {
        let home = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let (url, head) = serve(200, listing());
        let list = refresh_in(home.path(), &url, &mut super::super::auth::Token("fake-token".into()), &stop).unwrap();
        let head = head.recv().unwrap();
        assert!(head.starts_with("GET /v1/models HTTP/1.1\r\n") && head.contains("\r\nAuthorization: Bearer fake-token\r\n"), "{head}");
        assert_eq!(head.to_ascii_lowercase().matches("\r\nuser-agent: collab/").count(), 1, "{head}");
        let slugs: Vec<&str> = list.iter().map(|m| m.slug.as_str()).collect();
        assert!(slugs.contains(&"gpt-6.2-sol") && !slugs.contains(&"gpt-6.2-astra"), "{slugs:?}");
        let kept = kept_at(&home.path().join(FILE));
        assert_eq!(*kept, *list);
        let sol = kept.iter().find(|m| m.slug == "gpt-6.2-sol").unwrap();
        assert_eq!((sol.display_name.as_str(), sol.window), ("GPT-6.2-SOL", Some(500_000)));

        // a refusal keeps the list before and is not tried again
        let (url, head) = serve(401, "{}".into());
        let why = refresh_in(home.path(), &url, &mut super::super::auth::Token("fake-token".into()), &stop).unwrap_err();
        assert!(why.as_str().contains("HTTP 401"), "{why}");
        head.recv().unwrap();
        assert_eq!(*kept_at(&home.path().join(FILE)), *list);
    }

    /// `call` with the address of a fake service that answers with `status`
    /// and `body`: it sent one request, not more.
    pub(in crate::harness::openai) fn answered_once<T>(status: u16, body: &str, call: impl FnOnce(&str) -> T) -> T {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let got = std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut socket, _) = listener.accept().unwrap();
                let head: Vec<_> = BufReader::new(&mut socket).lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                assert_eq!(head[0], "GET /v1/models HTTP/1.1");
                write!(socket, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            call(&url)
        });
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "a second request");
        got
    }

    fn refused_list(status: u16, body: &str) -> ErrorText {
        let home = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        answered_once(status, body, |url| refresh_in(home.path(), url, &mut super::super::auth::Token("fake-token".into()), &stop)).unwrap_err()
    }

    /// Every body here is synthetic.
    #[test]
    fn synthetic_list_refusals_have_fixed_text_and_send_one_request() {
        let not_loaded = "Collab could not load the model list. Try again. If it repeats, copy the details for a report.";
        let ineligible = "ChatGPT plan use is unavailable for this account or workspace in Collab. Choose another account or workspace with access, or use an API key (billed separately).";
        let plan = |code: &str| format!(r#"{{"error":{{"code":"{code}","message":"fixture message"}}}}"#);
        for (case, status, body, expected, action) in [
            ("models-400", 400, plan("fixture_unknown"), format!("{not_loaded} (model list, HTTP 400, unrecognized code)"), Some(Action::TryAgain)),
            ("models-500", 500, "fixture gateway error".into(), format!("{not_loaded} (model list, HTTP 500)"), Some(Action::TryAgain)),
            (
                "models-401",
                401,
                plan("fixture_unknown"),
                "OpenAI could not verify this ChatGPT sign-in. Sign in with ChatGPT again. (model list, HTTP 401, unrecognized code)".into(),
                Some(Action::SignInAgain),
            ),
            (
                "models-403",
                403,
                r#"{"detail":"fixture detail"}"#.into(),
                "OpenAI denied access to the ChatGPT model list. Check what the account and workspace can use, or use an API key (billed separately). (model list, HTTP 403)".into(),
                None,
            ),
            (
                "models-ineligible",
                403,
                plan("subscription_sharing_user_not_eligible"),
                format!("{ineligible} (model list, HTTP 403, subscription_sharing_user_not_eligible)"),
                None,
            ),
            (
                "models-400-ineligible-synthetic",
                400,
                plan("subscription_sharing_user_not_eligible"),
                format!("{ineligible} (model list, HTTP 400, subscription_sharing_user_not_eligible)"),
                None,
            ),
            (
                "models-429",
                429,
                plan(super::super::USAGE_LIMIT),
                format!(
                    "You reached a ChatGPT usage limit in Collab. Check your ChatGPT usage to see your options: {} (model list, HTTP 429, {})",
                    super::super::MANAGE_USAGE,
                    super::super::USAGE_LIMIT
                ),
                None,
            ),
            ("models-shape", 200, "{}".into(), format!("{not_loaded} (model list, HTTP 200, model_list_format)"), Some(Action::TryAgain)),
        ] {
            let err = refused_list(status, &body);
            assert_eq!(err.as_str(), expected, "{case}");
            assert!(matches!(err, ErrorText::Notice(notice) if notice.action == action), "{case}");
        }
    }

    #[test]
    fn a_list_refusal_repeats_nothing_the_service_sent() {
        const SECRET: &str = "FIXTURE_ACCESS_KEY.valid_code_chars";
        const SENTENCE: &str = "Private fixture sentence returned from the service.";
        let home = tempfile::tempdir().unwrap();
        HOME.set(Some(home.path().to_owned()));
        let body = serde_json::json!({"error": {"code": SECRET, "message": SENTENCE}, "error_description": SENTENCE}).to_string();
        for status in [400, 401, 403, 429, 500] {
            let err = refused_list(status, &body);
            assert!(!format!("{err:?}").contains(SECRET) && !format!("{err:?}").contains(SENTENCE));
            crate::app::signin::assert_safe_refusal(err, UNKNOWN_CODE, &[SECRET, SENTENCE, "fake-token"]);
        }
        assert!(!super::super::failures::path().unwrap().exists(), "no line in the failures log");
        HOME.set(None);
    }

    #[test]
    fn a_list_request_without_an_answer_says_to_check_the_connection() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut login = super::super::auth::Token("fake-token".into());
        let err = refresh_in(home.path(), &format!("http://{free}/v1"), &mut login, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.as_str(), "Collab could not load the model list. Check your connection, then try again. (model list)");
        assert_eq!(unanswered(NOT_LOADED, STAGE, http::Error::Stopped).as_str(), "stopped");
    }

    #[test]
    fn refreshing_an_old_list_makes_effort_support_known() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(FILE);
        let old = r#"[{"slug":"gpt-test","display_name":"Test"}]"#;
        std::fs::write(&path, old).unwrap();
        let old_list: Vec<Model> = serde_json::from_str(old).unwrap();
        assert_eq!(old_list[0].effort_updates, None);
        assert!(serde_json::to_value(&old_list[0]).unwrap().get("effort_updates").is_none());

        let stop = AtomicBool::new(false);
        let mut login = super::super::auth::Token("fake-token".into());
        let (url, head) = serve(401, "{}".into());
        assert!(refresh_in(home.path(), &url, &mut login, &stop).is_err());
        head.recv().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);

        let (url, head) = serve(200, r#"{"models":[{"slug":"gpt-test","visibility":"list"}]}"#.into());
        let list = refresh_in(home.path(), &url, &mut login, &stop).unwrap();
        head.recv().unwrap();
        assert_eq!(list[0].effort_updates, Some(false));
        assert_eq!(*kept_at(&path), *list);
    }

    /// The default is the list's first in the plan's order
    /// (`priority`, as codex-rs's `ModelInfo` names it), not in the order
    /// it comes in; a hidden one is none; a list kept without the order
    /// decides nothing.
    #[test]
    fn the_default_is_the_plans_first_in_its_order() {
        // Pilot A's record keeps no priority: as codex-rs's own test's,
        // each its own, the last listed the first
        let mut record: serde_json::Value = serde_json::from_str(&listing()).unwrap();
        let models = record["models"].as_array_mut().unwrap();
        let n = models.len() as i64;
        for (i, m) in models.iter_mut().enumerate() {
            m["priority"] = (n - i as i64).into();
        }
        let mut list = parse(&record.to_string()).unwrap();
        let last = list.last().unwrap().slug.clone();
        assert_eq!(default_of(&list).map(|m| &m.slug), Some(&last));
        list.reverse();
        assert_eq!(default_of(&list).map(|m| &m.slug), Some(&last));
        // the hidden one first in the order: not listed, not the default
        let models = record["models"].as_array_mut().unwrap();
        let astra = models.iter().position(|m| m["slug"] == "gpt-6.2-astra").unwrap();
        models[astra]["priority"] = (-1).into();
        assert_eq!(default_of(&parse(&record.to_string()).unwrap()).map(|m| &m.slug), Some(&last));
        // kept whole, and read again with the order
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(FILE), serde_json::to_vec(&list).unwrap()).unwrap();
        assert_eq!(*kept_at(&home.path().join(FILE)), *list);
        // a list kept before: no order, no default
        let old = r#"[{"slug":"gpt-6.2-sol","display_name":"GPT-6.2-Sol","window":500000}]"#;
        let old: Vec<Model> = serde_json::from_str(old).unwrap();
        assert_eq!((old[0].priority, default_of(&old)), (None, None));
        assert_eq!(default_of(&[]), None);
    }
}
