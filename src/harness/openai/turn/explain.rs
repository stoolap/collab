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

//! What the person reads of a failed request: what happened, what to do,
//! and a detail of names from Collab's own list. A text of the service is
//! never a part of it.

use super::request::Tried;
use super::*;
use crate::harness::notice::{Detail, Notice};
use crate::harness::openai::api_key;
use crate::harness::openai::models::REPORT;
use responses::ApiRefusal;

const WAIT: &str = "Wait a moment, then try again.";
const UNAVAILABLE: &str = "OpenAI is temporarily unavailable";

/// `tried`'s last try, which ended with `error`, as a notice; none for an
/// error with words of its own: a /stop, a sign-in, a system error, a
/// refused image or MCP tool.
pub(super) fn explain(tried: &Tried, error: &Error) -> Option<Notice> {
    let failure = tried.last_failure();
    let (title, next) = match error {
        _ if tried.sign_in_failed => return None,
        Error::Idle => ("OpenAI sent nothing for too long", "Try again."),
        Error::Status(_, why) if why.starts_with(responses::BAD_SCHEMA) => return None,
        Error::Status(_, why) if why == responses::BAD_IMAGE => ("OpenAI rejected an image in this request", "Use a different image, then try again."),
        Error::Status(status, _) => refused(tried, *status),
        Error::Failed(_) | Error::RetryExhausted(_) | Error::Bad(_) | Error::Io(_) => {
            let failure = failure?;
            match failure.status {
                200..300 => cut(tried, failure, matches!(error, Error::RetryExhausted(_))),
                status => refused(tried, status),
            }
        }
        _ => return None,
    };
    // a stream's 200 is no part of why it failed
    let status = if let Error::Status(status, _) = error { Some(*status) } else { tried.status };
    let status = status.filter(|status| !(200..300).contains(status));
    let code = tried.attempt_code().or_else(|| failure?.reason);
    Some(Notice::new(title, next, Detail { stage: "request", status, code }, None))
}

/// A cause that the code gives, whatever the status is.
fn by_code(tried: &Tried) -> Option<(&'static str, &'static str)> {
    if let Some((title, next, _)) = tried.plan_refusal.and_then(responses::plan_notice) {
        return Some((title, next));
    }
    let plan = tried.route == Route::Plan;
    match tried.last_failure().map(|failure| failure.refusal()) {
        Some(ApiRefusal::CyberPolicy) => {
            return Some(("OpenAI blocked this request under its cybersecurity policy", "Collab did not retry it. Retry asks the member to continue."));
        }
        Some(ApiRefusal::Quota) if !plan => return Some(api_key::QUOTA_LIMIT),
        Some(ApiRefusal::RateLimit(_)) if !plan => return Some(("The OpenAI API is limiting requests", tried.limited.unwrap_or(WAIT))),
        _ => {}
    }
    Some(match tried.attempt_code()? {
        responses::NOT_INCLUDED if plan => (
            "This request is not included in your ChatGPT usage",
            "Check what the account and workspace can use, choose another model, or use an API key (billed separately).",
        ),
        responses::QUOTA | "credit_balance_exhausted" => {
            ("The request hit a billing or usage limit", "Check the usage and limits of the account. Trying again will not help.")
        }
        responses::RATE | "slow_down" => ("OpenAI is limiting requests", WAIT),
        "model_not_found" => ("This model is not available to this request", "Choose another model."),
        code if responses::TRANSIENT.contains(&code) => (UNAVAILABLE, WAIT),
        _ => return None,
    })
}

/// A refusal before the stream.
fn refused(tried: &Tried, status: u16) -> (&'static str, &'static str) {
    let plan = tried.route == Route::Plan;
    // an API key's 401 and 403 are for the key, whatever the code says
    match status {
        401 if !plan => return api_key::NOT_ACCEPTED,
        403 if !plan => return ("This API key does not have access to this request", "Check the key's permissions and project, or use another API key."),
        _ => {}
    }
    by_code(tried).unwrap_or(match status {
        401 => ("OpenAI could not verify this ChatGPT sign-in", "Sign in with ChatGPT again."),
        403 => ("OpenAI denied access to the ChatGPT plan", "Check what the account and workspace can use, or use an API key (billed separately)."),
        429 if plan => ("OpenAI did not accept the request now", "The answer names no cause. Check your ChatGPT usage, or try again later."),
        429 => ("OpenAI did not accept the request now", "The answer names no cause. Check the API project's limits, or try again later."),
        500.. => (UNAVAILABLE, WAIT),
        _ => ("OpenAI rejected the request", "The answer names no cause. Copy the details if you report it."),
    })
}

/// A response that began and did not complete.
fn cut(tried: &Tried, failure: &responses::ApiFailure, exhausted: bool) -> (&'static str, &'static str) {
    if failure.closed() {
        let next = if exhausted { "Collab reached its retry limit. Choose Retry to continue." } else { "Try again." };
        return ("The connection closed before the response completed", next);
    }
    by_code(tried).unwrap_or(match (failure.reason, failure.code_or_type()) {
        (Some(responses::OUTPUT_LIMIT), _) => ("The response reached its output limit", "Ask for a shorter answer or split the request."),
        (Some("content_filter"), _) => ("OpenAI's content filter stopped the response", "Change the request, then try again."),
        (_, "invalid_request_error" | "invalid_prompt") => ("OpenAI rejected the request", "The answer names no cause. Copy the details if you report it."),
        _ => ("OpenAI did not complete the response", REPORT),
    })
}
