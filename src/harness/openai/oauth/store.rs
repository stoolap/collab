//! The saved sign-in record and its lock across processes.

use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use super::super::auth::local;
use super::{DIRECT, FILE, ISSUER, TICK, write_secret};
use crate::http;
use crate::platform::paths::make_dir;

/// The lock its refreshes take, one at a time across processes.
const LOCK: &str = "codex-login.lock";
/// An access token this close to its end is refreshed first.
const WINDOW: i64 = 5 * 60;

/// The sign-in as it is kept: the record OpenAI's sign-in page describes.
/// Signed out, only the host, the client and who it was are kept.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
pub(super) struct Record {
    /// This machine, to the authorization server: opaque, stable.
    pub(super) host_id: String,
    /// The client the first sign-in registered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) token_type: Option<String>,
    pub(super) scopes: Vec<String>,
    /// When the access token ends, in unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) expires_at: Option<i64>,
    /// No refresh before this, in unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) earliest_refresh_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) saved_at: Option<String>,
    /// The sign-in generation, compared only for equality. A refresh keeps it.
    /// Fractional seconds reduce collisions between sign-ins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) signed_in_at: Option<String>,
    /// When the person signed out (`collab logout openai --chatgpt` or `/logout openai --chatgpt`): a
    /// refresh the server refused signs out too, but does not write it.
    /// A new sign-in takes it away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) signed_out_at: Option<String>,
}

/// Who it is, with no token: a debug print shows no secret.
impl std::fmt::Debug for Record {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Record").field("client_id", &self.client_id).field("subject", &self.subject).field("signed_in", &self.access_token.is_some()).finish()
    }
}

impl Record {
    /// Signed out: the tokens and their scopes gone.
    pub(super) fn sign_out(&mut self) {
        self.access_token = None;
        self.refresh_token = None;
        self.token_type = None;
        self.scopes.clear();
        self.expires_at = None;
        self.earliest_refresh_at = None;
        self.saved_at = None;
    }

    /// Whether its access token is to be refreshed at `now`.
    pub(super) fn due(&self, now: i64) -> bool {
        self.expires_at.is_none_or(|end| end - now <= WINDOW) && self.earliest_refresh_at.is_none_or(|t| now >= t)
    }

    /// A token answer's tokens, taken together. A refresh's answer with no
    /// scope keeps the grant's scopes; a new sign-in starts signed out.
    pub(super) fn take(&mut self, g: Granted, now: i64) {
        self.access_token = Some(g.access_token);
        if let Some(r) = g.refresh_token {
            self.refresh_token = Some(r);
        }
        if let Some(t) = g.token_type {
            self.token_type = Some(t);
        }
        if let Some(s) = g.scope {
            self.scopes = s.split_ascii_whitespace().map(str::to_owned).collect();
        }
        self.expires_at = g.expires_in.map(|s| now + s);
        self.earliest_refresh_at = g.earliest_refresh_at;
        self.saved_at = Some(stamp());
    }
}

/// A token endpoint's answer.
#[derive(Deserialize)]
pub(super) struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    pub(super) id_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
    earliest_refresh_at: Option<i64>,
}

/// Where the sign-in is kept, and the authorization server it is with.
pub(super) struct Store {
    pub(super) dir: PathBuf,
    pub(super) issuer: String,
}

impl Store {
    /// collab's home, with OpenAI's server; or, for a test's fake one,
    /// COLLAB_AUTH_URL, which is on this machine only.
    pub(super) fn here() -> Result<Store, String> {
        let dir = crate::platform::paths::collab_home().map_err(|e| e.to_string())?;
        let issuer = match std::env::var("COLLAB_AUTH_URL") {
            Ok(url) => local("COLLAB_AUTH_URL", &url)?,
            Err(_) => ISSUER.to_owned(),
        };
        Ok(Store { dir, issuer })
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.issuer)
    }

    /// The kept record, when it is this server's: one kept for another is
    /// refused, so that no token goes to a server it is not for.
    pub(super) fn read(&self) -> Result<Option<Record>, String> {
        let rec: Record = match std::fs::read_to_string(self.dir.join(FILE)) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| format!("{FILE} is not as collab writes it"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{FILE}: {e}")),
        };
        if rec.issuer.as_deref() != Some(&self.issuer) {
            return Err(format!("{FILE} is kept for another authorization server than {}: collab uses none of it", self.issuer));
        }
        Ok(Some(rec))
    }

    /// The record written whole or not at all, readable by its owner only,
    /// with this server's name. Signed out, without the plan's scope, or
    /// another person's, the models listed for the record before go.
    pub(super) fn write(&self, rec: &Record) -> Result<(), String> {
        let before = self.read().ok().flatten().and_then(|r| r.subject);
        if rec.access_token.is_none() || !rec.scopes.iter().any(|s| s == DIRECT) || before != rec.subject {
            let _ = std::fs::remove_file(self.dir.join(super::models::FILE));
        }
        let rec = &Record { issuer: Some(self.issuer.clone()), ..rec.clone() };
        write_secret(&self.dir, FILE, rec).map_err(|e| format!("{FILE}: {e}"))
    }

    /// The refresh lock, held until the file is dropped; another process
    /// holding it is waited for, until /stop. The system lets it go when a
    /// process dies, so no lock is ever left behind.
    pub(super) fn lock(&self, stop: &AtomicBool) -> Result<File, String> {
        let open = || -> io::Result<File> {
            make_dir(&self.dir)?;
            File::options().read(true).write(true).create(true).truncate(false).open(self.dir.join(LOCK))
        };
        let lock = open().map_err(|e| format!("{LOCK}: {e}"))?;
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(std::fs::TryLockError::WouldBlock) if stop.load(Ordering::Relaxed) => return Err(http::Error::Stopped.to_string()),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(TICK),
                Err(std::fs::TryLockError::Error(e)) => return Err(format!("{LOCK}: {e}")),
            }
        }
    }
}

pub(super) fn stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Where the sign-in is kept: a test's own collab home, as models::kept:
/// the user's sign-in, or its absence, never reaches a test.
pub(super) fn kept() -> Result<Store, String> {
    #[cfg(test)]
    return Ok(Store { dir: super::models::HOME.with_borrow(Clone::clone).ok_or("a test sets no collab home")?, issuer: ISSUER.to_owned() });
    #[cfg(not(test))]
    Store::here()
}
