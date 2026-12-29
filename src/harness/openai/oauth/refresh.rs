//! Access tokens for member requests and refresh under the store lock.

use std::sync::atomic::AtomicBool;

use super::super::auth::{Failure, Login, NOT_SIGNED_IN};
use super::store::{Granted, Record, Store, kept};
use super::{Action, DIRECT, ErrorText, IDLE, RESOURCE, call, client_refused, error_code, form, plan_not_granted, rejection};
use crate::http;

fn renew_failed(status: Option<u16>, code: Option<&'static str>) -> ErrorText {
    rejection("OpenAI could not renew your sign-in", "Your sign-in is still saved. Try again in a moment.", status, code, Action::TryAgain)
}

fn ended(status: Option<u16>, code: Option<&'static str>) -> Failure {
    Failure::SignIn(rejection(
        "Your saved sign-in no longer works",
        "Sign in with ChatGPT again, or sign out of ChatGPT in Collab to use an API key.",
        status,
        code,
        Action::SignInAgain,
    ))
}

/// The kept sign-in, as a member's requests use it: its access token,
/// refreshed before it ends.
pub struct Signed {
    store: Store,
    rec: Record,
}

impl Signed {
    /// The sign-in `collab login openai` kept.
    pub fn load() -> Result<Signed, Failure> {
        Signed::at(Store::here()?)
    }

    /// None only when there was no plan sign-in or the person signed out.
    /// A plan that ended on its own still blocks a switch to billed use.
    pub(in crate::harness::openai) fn before_api() -> Result<Option<Self>, Failure> {
        Self::before_api_at(kept()?)
    }

    pub(crate) fn allows_plan(&self) -> bool {
        self.rec.scopes.iter().any(|scope| scope == DIRECT)
    }

    pub(in crate::harness::openai) fn still_current(&self) -> Result<bool, Failure> {
        Ok(self.store.read()?.is_some_and(|r| r.access_token.is_some() && r.subject == self.rec.subject && r.signed_in_at == self.rec.signed_in_at))
    }

    pub(super) fn before_api_at(store: Store) -> Result<Option<Self>, Failure> {
        match store.read()? {
            Some(rec) if rec.access_token.is_some() => Ok(Some(Self { store, rec })),
            Some(rec) if rec.signed_out_at.is_none() => Err(ended(None, None)),
            _ => Ok(None),
        }
    }

    pub(super) fn at(store: Store) -> Result<Signed, Failure> {
        let rec = store.read()?.filter(|r| r.access_token.is_some()).ok_or_else(missing)?;
        Ok(Signed { store, rec })
    }

    /// Refreshes the access token under the lock: one another process
    /// refreshed while this waited is taken as it is, unless it is due too
    /// or is the `refused` one.
    fn refresh(&mut self, refused: Option<&str>, stop: &AtomicBool) -> Result<(), Failure> {
        let _lock = self.store.lock(stop)?;
        let kept = self.store.read()?.filter(|r| r.access_token.is_some()).ok_or_else(missing)?;
        let now = chrono::Utc::now().timestamp();
        self.rec = kept;
        // a token another process refreshed is taken: due, or the refused
        // one, it is refreshed, once the server allows it
        let wanted = match refused {
            Some(t) => self.rec.access_token.as_deref() == Some(t) && self.rec.earliest_refresh_at.is_none_or(|e| now >= e),
            None => self.rec.due(now),
        };
        if !wanted {
            return Ok(());
        }
        let client = self.rec.client_id.clone().unwrap_or_default();
        let token = self.rec.refresh_token.clone().unwrap_or_default();
        let body = form(&[("grant_type", "refresh_token"), ("client_id", &client), ("refresh_token", &token), ("resource", RESOURCE)]);
        let (status, text) = call(http::post_form(&self.store.url("/api/accounts/oauth/token"), body.as_bytes(), stop, IDLE)).map_err(|error| {
            Failure::Other(match error {
                http::Error::Stopped => error.to_string().into(),
                http::Error::Status(status, _) => renew_failed(Some(status), None),
                _ => renew_failed(None, None),
            })
        })?;
        if status != 200 {
            const UNUSABLE: [&str; 7] = [
                "invalid_grant",
                "invalid_refresh_token",
                "token_expired",
                "refresh_token_expired",
                "refresh_token_invalidated",
                "refresh_token_reused",
                "unauthorized",
            ];
            let code = error_code(&text, UNUSABLE.into_iter().chain(["invalid_client", "temporarily_unavailable"]));
            if (400..500).contains(&status) && code.is_some_and(|c| UNUSABLE.contains(&c)) {
                self.rec.sign_out();
                self.store.write(&self.rec)?;
                return Err(ended(Some(status), code));
            }
            if code == Some("invalid_client") {
                return Err(Failure::Other(client_refused(status, "Your sign-in is still saved. Update Collab, then try again.", Action::TryAgain)));
            }
            return Err(Failure::Other(renew_failed(Some(status), code)));
        }
        let g: Granted = serde_json::from_str(&text).map_err(|_| Failure::Other(renew_failed(Some(status), Some("token_response_format"))))?;
        self.rec.take(g, now);
        Ok(self.store.write(&self.rec)?)
    }
}

pub(super) fn missing() -> Failure {
    Failure::SignIn(NOT_SIGNED_IN.into())
}

impl Login for Signed {
    /// The access token, refreshed first when it is due; none without the
    /// plan's scope, checked on the token it returns.
    fn access(&mut self, stop: &AtomicBool) -> Result<String, Failure> {
        if self.rec.due(chrono::Utc::now().timestamp()) {
            self.refresh(None, stop)?;
        }
        if !self.rec.scopes.iter().any(|s| s == DIRECT) {
            return Err(Failure::SignIn(plan_not_granted()));
        }
        self.rec.access_token.clone().ok_or_else(missing)
    }

    /// A newer token when another process has one, else one refreshed,
    /// once the server allows it.
    fn refused(&mut self, token: &str, stop: &AtomicBool) -> Result<bool, Failure> {
        self.refresh(Some(token), stop)?;
        Ok(self.rec.access_token.as_deref().is_some_and(|t| t != token))
    }

    /// Under the lock sign-out takes: the same person, still signed in
    /// with the plan's scope, else nothing is written.
    fn keep(&mut self, stop: &AtomicBool, write: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        let _lock = self.store.lock(stop)?;
        let same = self.store.read()?.is_some_and(|r| r.access_token.is_some() && r.subject == self.rec.subject && r.scopes.iter().any(|s| s == DIRECT));
        if !same {
            return Err("OpenAI: the sign-in ended or changed while the models were listed; they are not kept".into());
        }
        write()
    }

    /// The time the sign-in was made: a new `collab login openai` is a new
    /// one. An older sign-in has none, and is "".
    fn sign_in(&self) -> Option<String> {
        Some(self.rec.signed_in_at.clone().unwrap_or_default())
    }

    fn quota_id(&self) -> Option<super::QuotaId> {
        if let (Some(account), Some(generation)) = (&self.rec.subject, &self.rec.signed_in_at) {
            return Some(super::QuotaId::Signed { account: account.clone(), generation: generation.clone() });
        }
        // A legacy record with no stable identity does not share quota
        // observations across different tokens.
        super::QuotaId::of_token(self.rec.access_token.as_deref()?)
    }
}
