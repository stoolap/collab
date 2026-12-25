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

//! `collab login openai`: Sign in
//! with ChatGPT for an OpenAI member, as OpenAI's pages have it
//! (developers.openai.com/siwc/token-sharing-open-source: sign-in,
//! token-reference, profiles-and-sessions, errors-and-recovery,
//! self-hosted-vms). collab registers as its own client; the tokens stay
//! in collab's home, its owner's alone, and collab refreshes them.

use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::harness::notice::{Action, Detail, ErrorText, Notice, UNKNOWN_CODE};
use crate::harness::sign_in::{AUTHORIZE, BadAddress, CALLBACK, PastedAddress, SignInEvent};
use crate::platform::browser::opener;

use self::returns::Waiting;
use super::auth::{Failure, Login, NOT_SIGNED_IN, local};
use crate::http;
use crate::platform::paths::make_dir;
pub(super) use crate::platform::paths::write_secret;
use crate::settings_paths::OPENAI_LOGIN as FILE;

/// OpenAI's authorization server.
const ISSUER: &str = "https://auth.openai.com";
/// The service the tokens are for.
const RESOURCE: &str = "https://api.openai.com/v1";
/// Who the person is, and the use of their plan.
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope without which no request goes to the service.
const DIRECT: &str = "chatgpt.tokens.use.direct";
/// The client a first sign-in registers through; never kept.
const DYNAMIC: &str = "dynamic_agent_client";
/// The port a sign-in listens on first: a fixed one, so that
/// `ssh -L 1455:127.0.0.1:1455` reaches it from another machine.
const PORT: u16 = 1455;
/// How long a sign-in waits for the browser.
const LISTEN: Duration = Duration::from_secs(10 * 60);
/// An access token this close to its end is refreshed first.
const WINDOW: i64 = 5 * 60;
/// The longest a request to the authorization server waits with nothing
/// heard.
const IDLE: Duration = Duration::from_secs(20);
/// How often a wait looks at /stop.
const TICK: Duration = Duration::from_millis(100);
/// The most of an answer read.
const BODY_MAX: usize = 64 << 10;
/// The lock its refreshes take, one at a time across processes.
const LOCK: &str = "codex-login.lock";

/// The sign-in as it is kept: the record OpenAI's sign-in page describes.
/// Signed out, only the host, the client and who it was are kept.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
struct Record {
    /// This machine, to the authorization server: opaque, stable.
    host_id: String,
    /// The client the first sign-in registered.
    #[serde(skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_type: Option<String>,
    scopes: Vec<String>,
    /// When the access token ends, in unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
    /// No refresh before this, in unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    earliest_refresh_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved_at: Option<String>,
    /// The sign-in generation, compared only for equality. A refresh keeps it.
    /// Fractional seconds reduce collisions between sign-ins.
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_in_at: Option<String>,
    /// When the person signed out (`collab logout openai --chatgpt` or `/logout openai --chatgpt`): a
    /// refresh the server refused signs out too, but does not write it.
    /// A new sign-in takes it away.
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_out_at: Option<String>,
}

/// Who it is, with no token: a debug print shows no secret.
impl std::fmt::Debug for Record {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Record").field("client_id", &self.client_id).field("subject", &self.subject).field("signed_in", &self.access_token.is_some()).finish()
    }
}

impl Record {
    /// Signed out: the tokens and their scopes gone.
    fn sign_out(&mut self) {
        self.access_token = None;
        self.refresh_token = None;
        self.token_type = None;
        self.scopes.clear();
        self.expires_at = None;
        self.earliest_refresh_at = None;
        self.saved_at = None;
    }

    /// Whether its access token is to be refreshed at `now`.
    fn due(&self, now: i64) -> bool {
        self.expires_at.is_none_or(|end| end - now <= WINDOW) && self.earliest_refresh_at.is_none_or(|t| now >= t)
    }

    /// A token answer's tokens, taken together. A refresh's answer with no
    /// scope keeps the grant's scopes; a new sign-in starts signed out.
    fn take(&mut self, g: Granted, now: i64) {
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
struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
    earliest_refresh_at: Option<i64>,
}

/// Where the sign-in is kept, and the authorization server it is with.
struct Store {
    dir: PathBuf,
    issuer: String,
}

impl Store {
    /// collab's home, with OpenAI's server; or, for a test's fake one,
    /// COLLAB_AUTH_URL, which is on this machine only.
    fn here() -> Result<Store, String> {
        let dir = crate::platform::paths::collab_home().map_err(|e| e.to_string())?;
        let issuer = match std::env::var("COLLAB_AUTH_URL") {
            Ok(url) => local("COLLAB_AUTH_URL", &url)?,
            Err(_) => ISSUER.to_owned(),
        };
        Ok(Store { dir, issuer })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.issuer)
    }

    /// The kept record, when it is this server's: one kept for another is
    /// refused, so that no token goes to a server it is not for.
    fn read(&self) -> Result<Option<Record>, String> {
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
    fn write(&self, rec: &Record) -> Result<(), String> {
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
    fn lock(&self, stop: &AtomicBool) -> Result<File, String> {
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

/// One sign-in attempt: what its answer is checked against.
struct Attempt {
    /// The authorization request, for the browser.
    url: String,
    redirect: String,
    verifier: String,
    state: String,
    nonce: String,
}

/// An attempt for `rec`'s host, answered on `port`: a first sign-in
/// registers collab; a later one goes with the client it registered.
fn begin(store: &Store, rec: &Record, port: u16) -> Result<Attempt, String> {
    let verifier = b64(&random::<32>()?);
    let challenge = b64(&Sha256::digest(verifier.as_bytes()));
    let (state, nonce) = (b64(&random::<16>()?), b64(&random::<16>()?));
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK}");
    let mut q = vec![("response_type", "code"), ("redirect_uri", &redirect), ("scope", SCOPE), ("resource", RESOURCE)];
    q.extend([("state", state.as_str()), ("nonce", &nonce), ("code_challenge_method", "S256"), ("code_challenge", &challenge)]);
    q.push(("ext_agent_host_id", &rec.host_id));
    match &rec.client_id {
        Some(id) => {
            // no id_token_hint: the address is printed and given to a browser
            q.push(("client_id", id));
            q.extend(rec.email.as_deref().map(|e| ("login_hint", e)));
        }
        None => q.extend([("client_id", DYNAMIC), ("agent_name_hint", "collab")]),
    }
    let url = format!("{}?{}", store.url(AUTHORIZE), form(&q));
    Ok(Attempt { url, redirect, verifier, state, nonce })
}

/// The sign-in `query` answers, checked and kept: its code exchanged, its
/// ID token's signature and claims checked against `a`.
fn finish(store: &Store, mut rec: Record, a: &Attempt, query: &str, stop: &AtomicBool) -> Result<Record, ErrorText> {
    let p = params(query);
    let get = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    if get("state") != Some(a.state.as_str()) {
        return Err(uncompleted(None, Some("callback_state_mismatch")));
    }
    if let Some(e) = get("error") {
        return Err(callback_error(e, get("error_description")));
    }
    let given = get("code").ok_or_else(|| uncompleted(None, Some("callback_missing_code")))?;
    let client = match (&rec.client_id, get("client_id")) {
        (Some(kept), Some(c)) if c != kept => return Err(uncompleted(None, Some("callback_client_mismatch"))),
        (Some(kept), _) => kept.clone(),
        (None, Some(c)) if c != DYNAMIC => c.to_owned(),
        (None, _) => return Err(uncompleted(None, Some("callback_missing_client"))),
    };
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client),
        ("code", given),
        ("code_verifier", &a.verifier),
        ("redirect_uri", &a.redirect),
        ("resource", RESOURCE),
    ]);
    let (status, text) = call(http::post_form(&store.url("/api/accounts/oauth/token"), body.as_bytes(), stop, IDLE)).map_err(sign_in_transport)?;
    if status != 200 {
        let code = error_code(&text, ["invalid_grant", "invalid_client"]);
        return Err(match code {
            Some("invalid_grant") => rejection(
                "The sign-in code was not accepted",
                "Start a new sign-in and use the return address from that attempt.",
                Some(status),
                code,
                Action::SignInAgain,
            ),
            Some("invalid_client") => client_refused(status, "Update Collab, then sign in again.", Action::SignInAgain),
            _ if status >= 500 => service_unavailable(Some(status), code),
            _ => uncompleted(Some(status), code),
        });
    }
    let g: Granted = serde_json::from_str(&text).map_err(|_| uncompleted(Some(status), Some("token_response_format")))?;
    let id = g.id_token.as_deref().ok_or_else(|| unverifiable(Some(status), "id_token_missing"))?;
    let mut keys = http::get(&store.url("/.well-known/jwks.json"), &[], stop, IDLE).map_err(sign_in_transport)?;
    if keys.status != 200 {
        return Err(service_unavailable(Some(keys.status), None));
    }
    let jwks = keys.text(BODY_MAX).map_err(sign_in_transport)?;
    let jwks: Value = serde_json::from_str(&jwks).map_err(|_| unverifiable(Some(keys.status), "issuer_keys_format"))?;
    let who = verify(id, &jwks, &store.issuer, &client, &a.nonce, chrono::Utc::now().timestamp()).map_err(|code| unverifiable(Some(status), code))?;
    if rec.subject.as_ref().is_some_and(|s| *s != who.sub) {
        return Err(rejection(
            "This is not the ChatGPT account registered with Collab",
            "Sign in with the previously registered account.",
            Some(status),
            Some("account_mismatch"),
            Action::SignInAgain,
        ));
    }
    let _lock = store.lock(stop)?;
    if stop.load(Ordering::Relaxed) {
        return Err(http::Error::Stopped.to_string().into());
    }
    if rec.client_id.is_none() {
        let kept = store.read()?;
        if kept.as_ref().is_some_and(|r| r.client_id.is_some() && r.host_id == rec.host_id) {
            return Err("Another sign-in finished first. collab kept that sign-in.".into());
        }
        if kept.as_ref() != Some(&rec) {
            return Err("The sign-in record changed. Start sign-in again.".into());
        }
    }
    rec.client_id = Some(client);
    rec.subject = Some(who.sub);
    rec.email = who.email;
    rec.sign_out();
    rec.take(g, chrono::Utc::now().timestamp());
    rec.signed_in_at = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true));
    rec.signed_out_at = None;
    store.write(&rec)?;
    Ok(rec)
}

/// An answer's status and text; a body over BODY_MAX is an error.
fn call(res: Result<http::Response<'_>, http::Error>) -> Result<(u16, String), http::Error> {
    let mut res = res?;
    let text = res.text(BODY_MAX)?;
    Ok((res.status, text))
}

/// Return a name from the caller's fixed list, not from the response body.
fn error_code(body: &str, known: impl IntoIterator<Item = &'static str>) -> Option<&'static str> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let error = v.get("error")?;
    let code = error.as_str().or_else(|| error.get("code")?.as_str())?;
    Some(known.into_iter().find(|&name| name == code).unwrap_or(UNKNOWN_CODE))
}

fn callback_error(code: &str, description: Option<&str>) -> ErrorText {
    if code == "access_denied" && description == Some("missing_codex_entitlement") {
        return rejection(
            "Codex is not enabled for this workspace",
            "Choose a workspace with access, or ask its administrator to enable it.",
            None,
            Some("missing_codex_entitlement"),
            Action::SignInAgain,
        );
    }
    uncompleted(None, Some(if code == "access_denied" { "access_denied" } else { UNKNOWN_CODE }))
}

fn rejection(title: &'static str, next: &'static str, status: Option<u16>, code: Option<&'static str>, action: Action) -> ErrorText {
    Notice::new(title, next, Detail { stage: "sign-in", status, code }, Some(action)).into()
}

const NEW_ATTEMPT: &str = "Start a new sign-in. If it fails again, copy the details for a report.";

fn uncompleted(status: Option<u16>, code: Option<&'static str>) -> ErrorText {
    rejection("Collab could not complete the sign-in", NEW_ATTEMPT, status, code, Action::SignInAgain)
}

fn unverifiable(status: Option<u16>, code: &'static str) -> ErrorText {
    rejection("Collab could not verify the sign-in", NEW_ATTEMPT, status, Some(code), Action::SignInAgain)
}

fn client_refused(status: u16, next: &'static str, action: Action) -> ErrorText {
    rejection("OpenAI refused Collab's sign-in client", next, Some(status), Some("invalid_client"), action)
}

fn service_unavailable(status: Option<u16>, code: Option<&'static str>) -> ErrorText {
    rejection("OpenAI's sign-in service did not answer", "Wait a moment, then try again.", status, code, Action::TryAgain)
}

fn plan_not_granted() -> ErrorText {
    rejection(
        "ChatGPT plan use is not enabled in Collab",
        "Sign in again and allow Collab to use your plan, or choose an API key with separate billing.",
        None,
        Some("plan_scope_missing"),
        Action::SignInAgain,
    )
}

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

fn sign_in_transport(error: http::Error) -> ErrorText {
    match error {
        http::Error::Stopped => error.to_string().into(),
        http::Error::Status(status, _) => service_unavailable(Some(status), None),
        _ => service_unavailable(None, None),
    }
}

/// An ID token's claims, the part read here.
#[derive(Deserialize)]
struct IdClaims {
    iss: String,
    aud: Audience,
    exp: i64,
    nonce: Option<String>,
    sub: String,
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

/// The ID token `jwt`'s claims, when it is RS256 signed by a key of
/// `jwks` its `kid` names, from `issuer` to `client`, unexpired at `now`,
/// and of this attempt's `nonce`.
fn verify(jwt: &str, jwks: &Value, issuer: &str, client: &str, nonce: &str, now: i64) -> Result<IdClaims, &'static str> {
    let mut parts = jwt.split('.');
    let (Some(head), Some(body), Some(sig), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("id_token_format");
    };
    let signed = &jwt[..head.len() + 1 + body.len()];
    let head: Value = base64url(head).and_then(|h| serde_json::from_slice(&h).ok()).ok_or("id_token_header")?;
    if head.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("id_token_algorithm");
    }
    let kid = head.get("kid").and_then(Value::as_str).ok_or("id_token_key_missing")?;
    let keys = jwks.get("keys").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let key = keys.iter().find(|k| k.get("kid").and_then(Value::as_str) == Some(kid) && k.get("kty").and_then(Value::as_str) == Some("RSA"));
    let key = key.ok_or("id_token_key_unknown")?;
    let part = |name: &str| key.get(name).and_then(Value::as_str).and_then(base64url).ok_or("issuer_key_format");
    let rsa = ring::signature::RsaPublicKeyComponents { n: part("n")?, e: part("e")? };
    let sig = base64url(sig).ok_or("id_token_signature_format")?;
    rsa.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &sig).map_err(|_| "id_token_signature")?;
    let c: IdClaims = base64url(body).and_then(|b| serde_json::from_slice(&b).ok()).ok_or("id_token_claims")?;
    let aud = match &c.aud {
        Audience::One(a) => a == client,
        Audience::Many(a) => a.iter().any(|a| a == client),
    };
    let fail = if c.iss != issuer {
        "id_token_issuer"
    } else if !aud {
        "id_token_audience"
    } else if c.exp <= now {
        "id_token_expired"
    } else if c.nonce.as_deref() != Some(nonce) {
        "id_token_nonce"
    } else {
        return Ok(c);
    };
    Err(fail)
}

/// Wait for a return address for this attempt, from the browser or pasted.
fn wait(
    l: &TcpListener,
    paste: &mpsc::Receiver<String>,
    until: Instant,
    stop: &AtomicBool,
    a: &Waiting,
    mut show: impl FnMut(SignInEvent<'_>) -> Result<(), String>,
) -> Result<String, String> {
    l.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let mut desktop = false;
    loop {
        if a.desktop_listens() != desktop {
            desktop = !desktop;
            show(SignInEvent::DesktopListens(desktop))?;
        }
        if stop.load(Ordering::Relaxed) {
            return Err(http::Error::Stopped.to_string());
        }
        if Instant::now() >= until {
            return Err(format!("no sign-in came in 10 minutes: {AGAIN}"));
        }
        match l.accept() {
            Ok((s, _)) => match answer(s, until, stop, &a.state) {
                Some(Ok(q)) => return Ok(q),
                // the browser came back with another attempt's state
                Some(Err(())) => show(SignInEvent::InvalidAddress(BadAddress::Attempt))?,
                None => {}
            },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        if let Ok(line) = paste.try_recv() {
            match pasted_query(&line, port, &a.state) {
                Ok(query) => return Ok(query.to_owned()),
                Err(why) => show(SignInEvent::InvalidAddress(why))?,
            }
        }
        std::thread::sleep(TICK);
    }
}

fn pasted_query<'a>(line: &'a str, port: u16, state: &str) -> Result<&'a str, BadAddress> {
    let address = PastedAddress::parse(line)?;
    if address.is_sign_in_link() {
        return Err(BadAddress::SignInLink(address.summary("")));
    }
    let Some(got) = address.callback_port() else { return Err(BadAddress::Other(address.summary(""))) };
    if got != port {
        return Err(BadAddress::Port(address.summary("")));
    }
    let query = address.query.ok_or_else(|| BadAddress::Other(address.summary("")))?;
    if query.len() > 8 << 10 {
        return Err(BadAddress::Long);
    }
    if !state_matches(query, state) {
        return Err(BadAddress::Attempt);
    }
    Ok(query)
}

fn state_matches(query: &str, state: &str) -> bool {
    let mut has_state = false;
    let mut has_code = false;
    for part in query.split('&') {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        match dec(key).as_deref() {
            Some("state") if has_state || dec(value).as_deref() != Some(state) => return false,
            Some("state") => has_state = true,
            Some("code") if has_code => return false,
            Some("code") => has_code = true,
            _ => {}
        }
    }
    has_state
}

/// The page has Tern's setup screen look: the bloom logo (the same
/// logo.svg, inline, as the page loads nothing), the word mark as in
/// collab.css `collab.word`, a centred title and a note in a narrow column,
/// left-aligned. Its colors are the web palette, web/src/tsp/theme.css, and
/// its logo has the web code screen's size.
const CALLBACK_PAGE: &str = concat!(
    r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>collab sign-in</title>
<style>
"#,
    include_str!("../../../web/src/tsp/theme.css"),
    r#"
:root { color-scheme: light dark; }
body {
    margin: 0;
    min-height: 100vh;
    display: grid;
    place-items: center;
    background: var(--theme-page);
    color: var(--theme-text);
    font: 15px/1.5 "Segoe UI Variable Text", "Segoe UI", -apple-system, BlinkMacSystemFont, "SF Pro Text", Inter, Cantarell, Roboto, system-ui, sans-serif;
    -webkit-font-smoothing: antialiased;
    text-align: center;
}
main { margin: 24px; display: flex; flex-direction: column; align-items: center; }
.logo { width: clamp(64px, min(30vw, 18vh), 120px); margin-bottom: 8px; color: var(--theme-brand); }
.logo svg { display: block; width: 100%; height: auto; }
h1 { margin: 0; font-size: 48px; line-height: 1.15; font-weight: 700; letter-spacing: -0.02em; }
p { margin: 0; }
.title { margin-top: 28px; font-size: 16px; font-weight: 600; }
.note { margin-top: 4px; max-width: 36ch; text-align: left; color: var(--theme-muted); }
</style>
</head>
<body>
<main>
<div class="logo" aria-hidden="true">"#,
    include_str!("../../app/logo.svg"),
    r#"</div>
<h1>collab</h1>
"#
);

/// Read only the first line. A slow browser cannot block cancellation, which
/// makes `go_on` false, or hold the listener beyond the attempt's deadline.
fn first_line(s: &mut TcpStream, until: Instant, go_on: &impl Fn() -> bool) -> Option<String> {
    s.set_nonblocking(false).ok()?;
    s.set_read_timeout(Some(TICK)).ok()?;
    s.set_write_timeout(Some(TICK)).ok()?;
    let mut bytes = [0; 8 << 10];
    let mut used = 0;
    let until = until.min(Instant::now() + Duration::from_secs(2));
    loop {
        if used == bytes.len() || !go_on() || Instant::now() >= until {
            return None;
        }
        match s.read(&mut bytes[used..]) {
            Ok(0) => return None,
            Ok(n) => {
                if let Some(end) = bytes[used..used + n].iter().position(|b| *b == b'\n') {
                    return std::str::from_utf8(&bytes[..used + end]).ok().map(str::to_owned);
                }
                used += n;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
            Err(_) => return None,
        }
    }
}

/// The query of a request for the callback, from the request's first line.
fn callback_query(line: &str) -> Option<&str> {
    line.strip_prefix("GET ")?.split_ascii_whitespace().next()?.strip_prefix(CALLBACK)?.strip_prefix('?')
}

fn answer(mut s: TcpStream, until: Instant, stop: &AtomicBool, state: &str) -> Option<Result<String, ()>> {
    let line = first_line(&mut s, until, &|| !stop.load(Ordering::Relaxed))?;
    let query = callback_query(&line).map(|q| if state_matches(q, state) { Ok(q.to_owned()) } else { Err(()) });
    let (status, message, next) = match &query {
        Some(Ok(_)) => ("200 OK", "Sign-in response received.", "Return to collab to see the result."),
        Some(Err(())) => ("400 Bad Request", "This response does not match the current sign-in attempt.", "Return to collab for the current sign-in link."),
        None => ("404 Not Found", "This is not a sign-in callback.", "Return to collab to start or retry sign-in."),
    };
    let _ = s.write_all(page(status, message, next).as_bytes());
    query
}

/// The response that shows `CALLBACK_PAGE` with these texts.
fn page(status: &str, message: &str, next: &str) -> String {
    let page = format!("{CALLBACK_PAGE}<p class=\"title\">{message}</p>\n<p class=\"note\">{next}</p>\n</main>\n</body>\n</html>\n");
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\r\n{page}",
        page.len()
    )
}

/// `collab login openai [--no-browser]`: signs in through a browser, on
/// this machine or another, and keeps the sign-in; what came of it is
/// written to `out`.
pub fn sign_in(out: &mut dyn Write, browser: bool, stop: &AtomicBool) -> Result<(), String> {
    let store = Store::here()?;
    let l = listener(PORT)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let said = sign_in_at(&store, &l, &rx, out, |url| browser && open(url, stop), stop)?;
    drop(l);
    writeln!(out, "{said}").map_err(|e| e.to_string())?;
    if let Some(listed) = list_models(&store, stop)? {
        writeln!(out, "{listed}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn listener(port: u16) -> Result<TcpListener, String> {
    TcpListener::bind(("127.0.0.1", port)).or_else(|_| returns::free_listener()).map_err(|e| e.to_string())
}

/// Where the sign-in is kept: a test's own collab home, as models::kept:
/// the user's sign-in, or its absence, never reaches a test.
fn kept() -> Result<Store, String> {
    #[cfg(test)]
    return Ok(Store { dir: super::models::HOME.with_borrow(Clone::clone).ok_or("a test sets no collab home")?, issuer: ISSUER.to_owned() });
    #[cfg(not(test))]
    Store::here()
}

pub(in crate::harness) fn plan_allowed() -> Result<bool, String> {
    Ok(kept()?.read()?.is_some_and(|r| r.access_token.is_some() && r.scopes.iter().any(|s| s == DIRECT)))
}

/// A kept token to revoke, or a sign-in that ended without an explicit sign-out.
pub(in crate::harness) fn can_sign_out() -> Result<bool, String> {
    Ok(kept()?.read()?.is_some_and(|r| r.refresh_token.is_some() || r.access_token.is_some() || r.signed_out_at.is_none()))
}

/// Whether the person signed out, and did not sign in since: not a
/// sign-in that ended on its own. None kept is signed out
/// too: a member moved off the codex wrapper waits for the first sign-in.
pub(in crate::harness) fn signed_out() -> Result<bool, String> {
    Ok(kept()?.read()?.is_none_or(|r| r.access_token.is_none() && r.signed_out_at.is_some()))
}

/// Whose the kept sign-in is: its subject, which a refresh keeps. None
/// when there is none.
pub(in crate::harness) fn account() -> Option<String> {
    kept().ok()?.read().ok()??.subject
}

/// The kept sign-in's subject and email, from one read: /spend's codex
/// reader compares the email and drops a result whose subject is no
/// longer the kept one's. A blank email is none.
pub(in crate::harness) fn account_and_email() -> (Option<String>, Option<String>) {
    match kept().and_then(|s| s.read()) {
        Ok(Some(r)) => (r.subject, r.email.filter(|e| !e.trim().is_empty())),
        _ => (None, None),
    }
}

/// When the kept sign-in last changed, and its size: a sign-in and a
/// sign-out written in the same tick of the clock differ in size. None
/// when there is none.
pub(in crate::harness) fn changed_at() -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(kept().ok()?.dir.join(FILE)).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// `/logout openai --chatgpt`: as `collab logout openai --chatgpt`, what came of it.
pub(in crate::harness) fn sign_out_here(stop: &AtomicBool) -> Result<&'static str, String> {
    sign_out_at(&kept()?, stop, Duration::from_secs(1)).map_err(|e| e.replace("Run `collab logout openai --chatgpt`", "Enter `/logout openai --chatgpt`"))
}

/// A sign-in that ended in a test's collab `dir`: the person's sign-out
/// if `on_purpose`, else a refresh the server refused.
#[cfg(test)]
pub(crate) fn sign_out_fake(dir: &std::path::Path, on_purpose: bool) {
    let rec = Record { host_id: "fake".into(), signed_out_at: on_purpose.then(|| "2026-12-08T21:00:00Z".into()), ..Record::default() };
    Store { dir: dir.to_owned(), issuer: ISSUER.to_owned() }.write(&rec).unwrap();
}

/// A fake sign-in with the plan's scope, kept in a test's collab `dir`.
#[cfg(test)]
pub(crate) fn sign_in_fake(dir: &std::path::Path) {
    sign_in_fake_as(dir, "fake-subject");
}

/// `sign_in_fake` with the account `subject`.
#[cfg(test)]
pub(crate) fn sign_in_fake_as(dir: &std::path::Path, subject: &str) {
    sign_in_fake_with(dir, subject, None);
}

/// `sign_in_fake_as` with the account's `email`.
#[cfg(test)]
pub(crate) fn sign_in_fake_with(dir: &std::path::Path, subject: &str, email: Option<&str>) {
    let rec = Record {
        host_id: "fake".into(),
        subject: Some(subject.into()),
        email: email.map(str::to_owned),
        access_token: Some("fake-token".into()),
        scopes: vec![DIRECT.into()],
        ..Record::default()
    };
    Store { dir: dir.to_owned(), issuer: ISSUER.to_owned() }.write(&rec).unwrap();
}

fn list_models(store: &Store, stop: &AtomicBool) -> Result<Option<String>, String> {
    list_models_with(store, stop, || super::auth::login().and_then(|(url, mut login)| super::models::refresh(&url, &mut *login, stop)))
}

fn list_models_with(
    store: &Store,
    stop: &AtomicBool,
    list: impl FnOnce() -> Result<std::sync::Arc<[super::models::Model]>, ErrorText>,
) -> Result<Option<String>, String> {
    if stop.load(Ordering::Relaxed) {
        return Err(http::Error::Stopped.to_string());
    }
    // the models the plan lists, once: a failure keeps the sign-in, and
    // the list kept before when it is the same person's
    if store.read()?.is_some_and(|r| r.scopes.iter().any(|s| s == DIRECT)) {
        let listed = list();
        if stop.load(Ordering::Relaxed) {
            return Err(http::Error::Stopped.to_string());
        }
        let said = match listed {
            Ok(ms) if ms.is_empty() => "The plan lists no OpenAI model.".to_owned(),
            Ok(ms) => format!(
                "OpenAI models: {}.",
                ms.iter().map(|m| format!("{} ({}{})", m.display_name, super::member::FEATURES.prefix, m.slug)).collect::<Vec<_>>().join(", ")
            ),
            Err(e) => format!("{e}; the sign-in is kept, and an OpenAI member's start lists them again."),
        };
        return Ok(Some(said));
    }
    Ok(None)
}

/// Run the same sign-in as the CLI, without touching the user's terminal.
/// Call on a worker thread. The caller can open `Address` in a browser.
pub(in crate::harness) fn interactive(
    paste: &mpsc::Receiver<String>,
    stop: &AtomicBool,
    fetch_models: bool,
    show: impl FnMut(SignInEvent<'_>),
) -> Result<String, ErrorText> {
    let store = Store::here()?;
    interactive_at(&store, &listener(PORT)?, paste, stop, fetch_models, show)
}

fn interactive_at(
    store: &Store,
    listener: &TcpListener,
    paste: &mpsc::Receiver<String>,
    stop: &AtomicBool,
    fetch_models: bool,
    mut show: impl FnMut(SignInEvent<'_>),
) -> Result<String, ErrorText> {
    let (said, allowed) = sign_in_with(store, listener, paste, stop, |event| {
        show(event);
        Ok(())
    })
    .map_err(|e| match e {
        ErrorText::Plain(text) => text.replace(AGAIN, "press Enter to try again").into(),
        notice => notice,
    })?;
    if stop.load(Ordering::Relaxed) {
        return Err(http::Error::Stopped.to_string().into());
    }
    if !allowed {
        return Err(plan_not_granted());
    }
    if fetch_models {
        let _ = list_models(store, stop)?;
    }
    Ok(said)
}

/// What to do next after a failed attempt, in the CLI.
const AGAIN: &str = "run `collab login openai` again";

/// The sign-in on `l` or `paste`, its steps written to `out`; `open`
/// opens the browser at an address, true when it could.
fn sign_in_at(
    store: &Store,
    l: &TcpListener,
    paste: &mpsc::Receiver<String>,
    out: &mut dyn Write,
    open: impl FnOnce(&str) -> bool,
    stop: &AtomicBool,
) -> Result<String, String> {
    let (mut open, mut at) = (Some(open), 0);
    sign_in_with(store, l, paste, stop, |event| match event {
        SignInEvent::Address { url, port } => {
            at = port;
            out.write_all(steps(url, port, open.take().is_some_and(|open| open(url))).as_bytes()).map_err(|e| e.to_string())
        }
        SignInEvent::InvalidAddress(why) => writeln!(out, "{}", why.says(at)).map_err(|e| e.to_string()),
        // Desktop asks a group's Web port, and this command has none.
        SignInEvent::DesktopListens(_) => Ok(()),
    })
    .map(|(said, _)| said)
    .map_err(String::from)
}

fn sign_in_with(
    store: &Store,
    l: &TcpListener,
    paste: &mpsc::Receiver<String>,
    stop: &AtomicBool,
    mut show: impl FnMut(SignInEvent<'_>) -> Result<(), String>,
) -> Result<(String, bool), ErrorText> {
    // a new host's ID is kept before its first attempt: it stays the same
    // whatever comes of it
    let rec = {
        let _lock = store.lock(stop)?;
        if stop.load(Ordering::Relaxed) {
            return Err(http::Error::Stopped.to_string().into());
        }
        match store.read()? {
            Some(r) => r,
            None => {
                let r = Record { host_id: host_id()?, issuer: Some(store.issuer.clone()), ..Record::default() };
                store.write(&r)?;
                r
            }
        }
    };
    let first_plan_use = rec.access_token.is_none() || !rec.scopes.iter().any(|s| s == DIRECT);
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let a = begin(store, &rec, port)?;
    let waiting = Waiting::new(&a.state, port);
    show(SignInEvent::Address { url: &a.url, port })?;
    let query = wait(l, paste, Instant::now() + LISTEN, stop, &waiting, &mut show)?;
    drop(waiting);
    let rec = finish(store, rec, &a, &query, stop)?;
    let who = rec.email.as_deref().unwrap_or("your ChatGPT account");
    let allowed = rec.scopes.iter().any(|s| s == DIRECT);
    let said = if allowed {
        if first_plan_use {
            format!(
                "You're using your ChatGPT plan. Eligible requests in collab use your plan. ChatGPT manages this usage separately from collab. {}: {}.\nSigned in as {who}.",
                super::MANAGE_USAGE_LABEL,
                super::MANAGE_USAGE
            )
        } else {
            format!("Signed in as {who}: OpenAI members use your ChatGPT plan.")
        }
    } else {
        format!("Signed in as {who}, but the plan's use was not allowed: OpenAI members cannot run. Run `collab login openai` again and allow it.")
    };
    Ok((said, allowed))
}

/// What the person does, in order: with a browser here, only sign in; with
/// none, the address goes to a browser elsewhere and its answer comes back
/// pasted: the one way shown.
fn steps(url: &str, port: u16, opened: bool) -> String {
    let first = if opened {
        "Continue with ChatGPT. A browser opened the sign-in page. If none did, or the browser is on another machine, do these steps:"
    } else {
        "No browser can be opened here. Continue with ChatGPT from a browser on any machine:"
    };
    format!(
        "{first}

  1. Open this address in the browser:

     {url}

  2. Sign in with ChatGPT and allow collab.
  3. The browser then goes to http://127.0.0.1:{port}/auth/callback?… On another machine than this one, that page does not open. This is expected.
  4. Copy the whole address from the browser's address bar, paste it here and press Enter.

collab waits 10 minutes.
"
    )
}

/// `collab logout openai --chatgpt`: the session revoked at the server, then the
/// tokens removed here unless stopped before confirmation. Keep the host and client.
pub fn sign_out(out: &mut dyn Write, stop: &AtomicBool) -> Result<(), String> {
    let said = sign_out_at(&kept()?, stop, Duration::from_secs(1))?;
    writeln!(out, "{said}").map_err(|e| e.to_string())
}

/// Under the refresh lock throughout: a refresh's new token is the one
/// revoked and removed, not one it replaced.
fn sign_out_at(store: &Store, stop: &AtomicBool, pause: Duration) -> Result<&'static str, String> {
    const NOT_SENT: &str = "Sign-out stopped. Nothing changed.";
    const UNKNOWN: &str = "Sign-out stopped. The server's answer is unknown. You are still signed in here. Run `collab logout openai --chatgpt` again.";
    let stopped = || stop.load(Ordering::Relaxed);
    if stopped() {
        return Err(NOT_SENT.into());
    }
    let _lock = store.lock(stop).map_err(|e| if stopped() { NOT_SENT.into() } else { e })?;
    if stopped() {
        return Err(NOT_SENT.into());
    }
    let Some(mut rec) = store.read()? else { return Ok("Not signed in.") };
    // the refresh token, which ends the session; a grant without one has
    // its access token revoked
    let (token, kind) = match (&rec.refresh_token, &rec.access_token) {
        (Some(r), _) => (r.clone(), "refresh_token"),
        (None, Some(a)) => (a.clone(), "access_token"),
        (None, None) => {
            if rec.signed_out_at.is_some() {
                return Ok("Not signed in.");
            }
            if stopped() {
                return Err(NOT_SENT.into());
            }
            rec.signed_out_at = Some(stamp());
            store.write(&rec)?;
            return Ok(if rec.client_id.is_some() { "The ChatGPT sign-in had already ended. Signed out here." } else { "Not signed in." });
        }
    };
    let client = rec.client_id.clone().unwrap_or_default();
    let body = form(&[("token", &token), ("token_type_hint", kind), ("client_id", &client)]);
    let mut revoked = false;
    if stopped() {
        return Err(NOT_SENT.into());
    }
    for n in 0..3 {
        if n > 0 && (!pause_for(pause, stop) || stopped()) {
            break;
        }
        match http::post_form(&store.url("/api/accounts/oauth/revoke"), body.as_bytes(), stop, IDLE).map(|res| res.status) {
            Ok(200..=299) => {
                revoked = true;
                break;
            }
            Ok(500..=599) | Err(_) => continue,
            Ok(_) => break,
        }
    }
    if !revoked && stopped() {
        return Err(UNKNOWN.into());
    }
    rec.sign_out();
    rec.signed_out_at = Some(stamp());
    store.write(&rec)?;
    Ok(if revoked { "Signed out." } else { "Signed out here, but OpenAI did not confirm it: disconnect collab in ChatGPT's settings (Connected apps)." })
}

fn stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Waits `d`; false on /stop.
fn pause_for(d: Duration, stop: &AtomicBool) -> bool {
    let until = Instant::now() + d;
    while Instant::now() < until {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(TICK.min(until - Instant::now()));
    }
    true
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
    pub(super) fn before_api() -> Result<Option<Self>, Failure> {
        Self::before_api_at(kept()?)
    }

    pub(crate) fn allows_plan(&self) -> bool {
        self.rec.scopes.iter().any(|scope| scope == DIRECT)
    }

    pub(super) fn still_current(&self) -> Result<bool, Failure> {
        Ok(self.store.read()?.is_some_and(|r| r.access_token.is_some() && r.subject == self.rec.subject && r.signed_in_at == self.rec.signed_in_at))
    }

    fn before_api_at(store: Store) -> Result<Option<Self>, Failure> {
        match store.read()? {
            Some(rec) if rec.access_token.is_some() => Ok(Some(Self { store, rec })),
            Some(rec) if rec.signed_out_at.is_none() => Err(ended(None, None)),
            _ => Ok(None),
        }
    }

    fn at(store: Store) -> Result<Signed, Failure> {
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

fn missing() -> Failure {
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

/// A new host's ID: a random UUID, as OpenAI's page has it.
fn host_id() -> Result<String, String> {
    let mut b = random::<16>()?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("urn:uuid:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// `N` bytes from the system's randomness.
fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).map_err(|_| "the system gave no randomness")?;
    Ok(b)
}

/// Opens a sign-in `Address` in a browser when this machine has a screen.
/// Call on a worker thread. Do not pass a pasted return address here.
pub(in crate::harness) fn open(url: &str, stop: &AtomicBool) -> bool {
    let Some(mut cmd) = opener(url, crate::platform::run::get().display) else { return false };
    let null = std::process::Stdio::null;
    open_with(cmd.stdin(null()).stdout(null()).stderr(null()), stop, Duration::from_secs(2))
}

fn open_with(cmd: &mut std::process::Command, stop: &AtomicBool, timeout: Duration) -> bool {
    if stop.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(mut child) = cmd.spawn() else { return false };
    let until = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::Relaxed) || Instant::now() >= until {
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(TICK.min(until.saturating_duration_since(Instant::now()))),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// `pairs` as a form, or a url's query.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut s = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            s.push('&');
        }
        enc(&mut s, k);
        s.push('=');
        enc(&mut s, v);
    }
    s
}

fn enc(out: &mut String, s: &str) {
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

/// A query's pairs, decoded; one that does not decode is left out.
fn params(q: &str) -> Vec<(String, String)> {
    q.split('&').filter_map(|p| p.split_once('=')).filter_map(|(k, v)| Some((dec(k)?, dec(v)?))).collect()
}

fn dec(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        match c {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = [b.next()?, b.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            }
            c => out.push(c),
        }
    }
    String::from_utf8(out).ok()
}

/// base64url with no padding, as PKCE and JWTs have it.
fn b64(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &x)| n | (x as u32) << (16 - 8 * i));
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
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

pub(in crate::harness) mod returns;
#[cfg(test)]
pub(crate) mod tests;
