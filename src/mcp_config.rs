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

//! The person's approved remote MCP servers, independent of any provider.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::mcp::{self, Tool};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::protected_file;

/// A remote server's record; its bytes are as before stdio came.
const FORMAT: u32 = 1;
/// A local server's record: an older collab refuses it as unsupported.
const STDIO_FORMAT: u32 = 2;

/// The global directory is never looked up relative to a repository.
pub fn directory() -> io::Result<PathBuf> {
    let home = crate::platform::paths::collab_home()?;
    if !home.is_absolute() {
        return Err(io::Error::other("Use an absolute COLLAB_HOME for MCP server settings."));
    }
    Ok(home.join("mcp"))
}
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < mcp::NAME_MAX - "mcp____".len()
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        && !matches!(name, "collab" | "con" | "prn" | "aux" | "nul")
        && !(name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt")) && name.as_bytes()[3].is_ascii_digit())
}

#[derive(Deserialize, Serialize)]
pub struct Server {
    v: u32,
    protocol: String,
    id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    tools: Vec<String>,
    authenticated: bool,
    /// A local server's program, an absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    /// The names of the variables the person gave; their values are in
    /// the `.env` file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    env: Vec<String>,
    /// A local server's approved tools as it listed them: a new session
    /// takes them from here, not from a process.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    definitions: Vec<Tool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    always_allow: BTreeMap<String, String>,
}

impl Server {
    /// A local server's program and arguments.
    pub fn command(&self) -> Option<(&str, &[String])> {
        self.command.as_deref().map(|c| (c, self.args.as_slice()))
    }

    pub fn env_names(&self) -> &[String] {
        &self.env
    }

    pub fn definitions(&self) -> &[Tool] {
        &self.definitions
    }

    /// Whether the record is whole: a remote server has a usable address
    /// and no command; a local one an absolute program and tools whose
    /// definitions are the approved ones.
    fn check(&self) -> Result<(), &'static str> {
        if self.tools.len() > mcp::TOOLS_MAX {
            return Err("Too many MCP tools.");
        }
        match (self.v, &self.command) {
            (FORMAT, None) if self.env.is_empty() && self.args.is_empty() && self.definitions.is_empty() => endpoint(&self.address).map(drop),
            (STDIO_FORMAT, Some(program)) if self.address.is_empty() && !self.authenticated => {
                if !Path::new(program).is_absolute() || command_len(program, &self.args) > mcp::stdio::COMMAND_MAX || self.args.len() > mcp::stdio::ARGS_MAX {
                    return Err("Invalid MCP command.");
                }
                if self.env.len() > ENV_MAX || !self.env.iter().all(|k| valid_env_name(k)) {
                    return Err("Invalid MCP variable names.");
                }
                if self.definitions.len() != self.tools.len() || !self.same_tools(&self.definitions) {
                    return Err("The MCP tool definitions are not the approved ones.");
                }
                Ok(())
            }
            _ => Err("Unsupported MCP settings."),
        }
    }

    pub fn allows(&self, tool: &Tool) -> bool {
        self.approved_fingerprint(tool).is_some()
    }

    pub(crate) fn approved_fingerprint(&self, tool: &Tool) -> Option<String> {
        let hash = fingerprint(tool);
        self.has_fingerprint(&hash).then_some(hash)
    }

    pub(crate) fn has_fingerprint(&self, hash: &str) -> bool {
        self.tools.iter().any(|approved| approved == hash)
    }

    pub(crate) fn always_allows(&self, tool: &str, hash: &str) -> bool {
        self.always_allowed_fingerprint(tool) == Some(hash)
    }

    pub(crate) fn always_allowed_fingerprint(&self, tool: &str) -> Option<&str> {
        self.always_allow.get(tool).map(String::as_str)
    }

    pub fn always_allowed_tools(&self) -> impl Iterator<Item = &str> {
        self.always_allow.keys().map(String::as_str)
    }

    /// Compare the usable tool definitions, not their order in the reply.
    pub(crate) fn same_tools(&self, tools: &[Tool]) -> bool {
        use std::collections::HashSet;
        let current: HashSet<_> = tools.iter().map(fingerprint).collect();
        let approved: HashSet<_> = self.tools.iter().map(String::as_str).collect();
        current.len() == approved.len() && current.iter().all(|hash| approved.contains(hash.as_str()))
    }

    /// Identity of this registration, even if the name and endpoint are reused.
    pub fn registration(&self) -> &str {
        &self.id
    }
}

fn checked_name(name: &str) -> io::Result<()> {
    if valid_name(name) { Ok(()) } else { Err(io::Error::other("Use a valid MCP server name (a-z, 0-9, _, -; not collab).")) }
}

pub fn read(dir: &Path, name: &str) -> io::Result<Option<Server>> {
    checked_name(name)?;
    if !settings_dir(dir)? {
        return Ok(None);
    }
    let file = match read_limited(&dir.join(format!("{name}.json"))) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(io::Error::other(format!("Cannot read MCP settings for {name}."))),
    };
    let mut server: Server = serde_json::from_slice(&file).map_err(|_| io::Error::other(format!("Invalid MCP settings for {name}.")))?;
    if !matches!(server.v, FORMAT | STDIO_FORMAT) || server.protocol != mcp::PROTOCOL {
        return Err(io::Error::other(format!("Unsupported MCP settings or protocol version for {name}.")));
    }
    server.check().map_err(io::Error::other)?;
    server.always_allow.retain(|tool, hash| !tool.is_empty() && tool.len() <= mcp::NAME_MAX && server.tools.contains(hash));
    Ok(Some(server))
}

pub fn list(dir: &Path) -> io::Result<Vec<(String, Server)>> {
    let mut entries = Vec::new();
    for name in names(dir)? {
        if let Some(server) = read(dir, &name)? {
            entries.push((name, server));
        }
    }
    Ok(entries)
}

fn off_marks(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.off"))
}

pub(crate) fn project_disabled(dir: &Path, name: &str, project: u64) -> io::Result<bool> {
    checked_name(name)?;
    let marks = off_marks(dir, name);
    if !settings_dir(&marks)? {
        return Ok(false);
    }
    match marks.join(format!("{project:016x}")).symlink_metadata() {
        Ok(mark) if mark.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other(format!("Invalid project setting for MCP server {name}."))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn set_project_disabled(dir: &Path, name: &str, project: u64, disabled: bool) -> io::Result<()> {
    checked_name(name)?;
    let unknown = || io::Error::other(format!("No MCP server named {name} is configured."));
    if !settings_dir(dir)? {
        return Err(unknown());
    }
    let _guard = lock(dir)?;
    read(dir, name)?.ok_or_else(unknown)?;
    if project_disabled(dir, name, project)? != disabled {
        let marks = off_marks(dir, name);
        let mark = marks.join(format!("{project:016x}"));
        if disabled {
            private_dir(&marks)?;
            File::options().write(true).create_new(true).open(mark)?;
        } else {
            fs::remove_file(mark)?;
        }
    }
    Ok(())
}

fn clear_off_marks(dir: &Path, name: &str) -> io::Result<()> {
    let marks = off_marks(dir, name);
    if settings_dir(&marks)? {
        fs::remove_dir_all(marks).map_err(|e| io::Error::other(format!("Cannot remove project settings for MCP server {name}: {e}")))?;
    }
    Ok(())
}

pub(crate) fn names(dir: &Path) -> io::Result<Vec<String>> {
    if !settings_dir(dir)? {
        return Ok(Vec::new());
    }
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(io::Error::other("Cannot list MCP server settings.")),
    };
    let mut names = Vec::new();
    for file in files {
        let file = file?;
        let filename = file.file_name();
        if let Some(name) = filename.to_str().and_then(|n| n.strip_suffix(".json")).filter(|n| valid_name(n)) {
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

/// A credential belongs to one registration, not a server name by itself.
pub fn token(dir: &Path, name: &str, server: &Server) -> io::Result<Option<String>> {
    if !server.authenticated {
        return Ok(None);
    }
    checked_name(name)?;
    let error = || io::Error::other(format!("Cannot read the MCP credential for {name}."));
    if !settings_dir(dir)? {
        return Err(error());
    }
    let file = fs::read_to_string(dir.join(format!("{name}.token"))).map_err(|_| error())?;
    let (id, token) = file.split_once('\n').ok_or_else(error)?;
    if id != server.id || !valid_token(token) {
        return Err(error());
    }
    Ok(Some(token.to_owned()))
}

pub fn valid_token(token: &str) -> bool {
    // RFC 6750 b64token. No quote or backslash can hide the token in JSON.
    let value = token.trim_end_matches('=');
    !value.is_empty() && token.len() <= 16 * 1024 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
}

/// A local server's variables, as the person gave them.
pub fn env(dir: &Path, name: &str, server: &Server) -> io::Result<Vec<(String, String)>> {
    if server.env.is_empty() {
        return Ok(Vec::new());
    }
    checked_name(name)?;
    let error = || io::Error::other(format!("Cannot read the MCP variables for {name}."));
    if !settings_dir(dir)? {
        return Err(error());
    }
    let file = read_limited(&dir.join(format!("{name}.env"))).map_err(|_| error())?;
    let saved: Secrets = serde_json::from_slice(&file).map_err(|_| error())?;
    let names: Vec<_> = saved.env.iter().map(|(k, _)| k).collect();
    if saved.id != server.id || names.len() != server.env.len() || !names.iter().zip(&server.env).all(|(a, b)| *a == b) {
        return Err(error());
    }
    Ok(saved.env)
}

#[derive(Deserialize, Serialize)]
struct Secrets {
    id: String,
    env: Vec<(String, String)>,
}

/// The most variables a local server may be given.
pub const ENV_MAX: usize = 32;

/// A variable's name as a shell would take it.
pub fn valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_') && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') && name.len() <= 128
}

/// A variable's value: no NUL, which no process can be given, and
/// as long as a token at most.
pub fn valid_env_value(value: &str) -> bool {
    !value.contains('\0') && value.len() <= 16 * 1024
}

/// The bytes the person sees of a command.
pub fn command_len(program: &str, args: &[String]) -> usize {
    program.len() + args.iter().map(String::len).sum::<usize>()
}

/// Publish the settings last. The caller has already shown the tools and asked.
pub fn save(dir: &Path, name: &str, address: &str, token: Option<&str>, tools: &[Tool]) -> io::Result<()> {
    checked_name(name)?;
    endpoint(address).map_err(io::Error::other)?;
    if token.is_some_and(|t| !valid_token(t)) {
        return Err(io::Error::other("Enter one valid MCP bearer token."));
    }
    let server = Server {
        v: FORMAT,
        protocol: mcp::PROTOCOL.to_owned(),
        id: String::new(),
        address: address.to_owned(),
        tools: tools.iter().map(fingerprint).collect(),
        authenticated: token.is_some(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        definitions: Vec::new(),
        always_allow: BTreeMap::new(),
    };
    publish(dir, name, server, token.map(|t| ("token", move |id: &str| format!("{id}\n{t}"))))
}

/// `save` of a local server: `program` absolute, as `add` resolved and
/// showed it, and its variables in a file of their own.
pub fn save_stdio(dir: &Path, name: &str, program: &str, args: &[String], env: &[(String, String)], tools: &[Tool]) -> io::Result<()> {
    checked_name(name)?;
    if env.iter().any(|(k, v)| !valid_env_name(k) || !valid_env_value(v)) {
        return Err(io::Error::other("Invalid MCP variable."));
    }
    let server = Server {
        v: STDIO_FORMAT,
        protocol: mcp::PROTOCOL.to_owned(),
        id: String::new(),
        address: String::new(),
        tools: tools.iter().map(fingerprint).collect(),
        authenticated: false,
        command: Some(program.to_owned()),
        args: args.to_vec(),
        env: env.iter().map(|(k, _)| k.clone()).collect(),
        definitions: tools.to_vec(),
        always_allow: BTreeMap::new(),
    };
    let secrets = |id: &str| serde_json::to_string(&Secrets { id: id.to_owned(), env: env.to_vec() }).unwrap_or_default();
    publish(dir, name, server, (!env.is_empty()).then_some(("env", secrets)))
}

/// Makes collab's private settings directory, if it is not there.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    settings_dir(dir)?;
    #[cfg(windows)]
    windows::protect(dir, true)?;
    Ok(())
}

/// Writes `server`, given a new registration id, and its secret file
/// `(suffix, contents of the id)`, the record last.
fn publish(dir: &Path, name: &str, mut server: Server, secret: Option<(&str, impl Fn(&str) -> String)>) -> io::Result<()> {
    server.check().map_err(io::Error::other)?;
    private_dir(dir)?;
    let _guard = lock(dir)?;
    remove_old_runs(dir);
    let record = dir.join(format!("{name}.json"));
    if fs::symlink_metadata(&record).is_ok() {
        return Err(io::Error::other(format!("Remove MCP server {name} before adding it again.")));
    }
    // A stopped removal can leave marks. A new registration starts on.
    clear_off_marks(dir, name)?;
    let id = ring::rand::generate::<[u8; 16]>(&ring::rand::SystemRandom::new()).map_err(|_| io::Error::other("Cannot create the MCP registration ID."))?;
    server.id = format!("{:032x}", u128::from_be_bytes(id.expose()));
    let bytes = serde_json::to_vec_pretty(&server)?;
    let secret = secret.map(|(suffix, contents)| (dir.join(format!("{name}.{suffix}")), contents(&server.id)));
    // `read` takes no larger file: none is written.
    if bytes.len() > mcp::BODY_MAX || secret.as_ref().is_some_and(|(_, contents)| contents.len() > mcp::BODY_MAX) {
        return Err(io::Error::other(format!("The settings of MCP server {name} are too large to save.")));
    }
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(&bytes)?;
    pending.as_file().sync_all()?;
    if let Some((path, contents)) = &secret {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        protect(file.path())?;
        file.write_all(contents.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|_| io::Error::other(format!("Cannot save the MCP credential for {name}.")))?;
    }
    if pending.persist_noclobber(record).is_err() {
        if secret.is_some_and(|(path, _)| fs::remove_file(path).is_err()) {
            return Err(io::Error::other(format!("Cannot save MCP server {name} or remove its unused credential.")));
        }
        return Err(io::Error::other(format!("Cannot save MCP server {name}.")));
    }
    Ok(())
}

/// Save approval for a pinned tool, not a later registration or definition.
pub(crate) fn allow_always(dir: &Path, name: &str, id: &str, tool: &str, hash: &str, eligible: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let _guard = lock(dir)?;
    eligible()?;
    let mut server = read(dir, name)?
        .filter(|s| s.registration() == id && s.has_fingerprint(hash))
        .ok_or_else(|| io::Error::other("The MCP registration or approved tool changed."))?;
    if !server.always_allows(tool, hash) {
        server.always_allow.insert(tool.into(), hash.into());
        rewrite(dir, name, &server)?;
    }
    Ok(())
}

pub fn revoke_always(dir: &Path, name: &str, tool: &str) -> io::Result<bool> {
    revoke_matching(dir, name, tool, None)
}

pub(crate) fn revoke_matching(dir: &Path, name: &str, tool: &str, approval: Option<(&str, &str)>) -> io::Result<bool> {
    checked_name(name)?;
    if !settings_dir(dir)? {
        return Ok(false);
    }
    let _guard = lock(dir)?;
    let Some(mut server) = read(dir, name)? else { return Ok(false) };
    if let Some((id, hash)) = approval
        && (server.registration() != id || !server.always_allows(tool, hash))
    {
        return Ok(false);
    }
    if server.always_allow.remove(tool).is_none() {
        return Ok(false);
    }
    rewrite(dir, name, &server)?;
    Ok(true)
}

/// Replace the record atomically under the settings lock. Leave its secrets alone.
fn rewrite(dir: &Path, name: &str, server: &Server) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(server)?;
    if bytes.len() > mcp::BODY_MAX {
        return Err(io::Error::other(format!("The settings of MCP server {name} are too large to save.")));
    }
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    protect(pending.path())?;
    pending.write_all(&bytes)?;
    pending.as_file().sync_all()?;
    crate::platform::paths::replace_kept(pending, &dir.join(format!("{name}.json")))
        .map_err(|_| io::Error::other(format!("Cannot save MCP server {name}.")))?;
    // a revoked approval does not come back after a power loss
    crate::platform::paths::sync_dir(dir)
}

/// A settings file, `mcp::BODY_MAX` bytes at most.
fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(mcp::BODY_MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > mcp::BODY_MAX {
        return Err(io::Error::other("The MCP settings file is too large."));
    }
    Ok(bytes)
}

pub fn remove(dir: &Path, name: &str) -> io::Result<bool> {
    checked_name(name)?;
    if !settings_dir(dir)? {
        return Ok(false);
    }
    let _guard = lock(dir)?;
    let remove_if_exists = |suffix| match fs::remove_file(dir.join(format!("{name}.{suffix}"))) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    let removed = remove_if_exists("json").map_err(|_| io::Error::other(format!("Cannot remove MCP server {name}.")))?;
    let mut secret = false;
    for suffix in ["token", "env"] {
        secret |= remove_if_exists(suffix).map_err(|_| io::Error::other(format!("MCP server {name} is inactive, but its credential could not be removed.")))?;
    }
    clear_off_marks(dir, name)?;
    // only an empty one: a running process may still use its files
    let _ = fs::remove_dir(work_dir(dir, name));
    Ok(removed || secret)
}

/// The working directory of every process of local server `name`. It is
/// one path, so a tool whose description names it stays as approved.
pub fn work_dir(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.run"))
}

/// Whether `work` holds files. A directory collab cannot list may hold
/// some: that is an error.
pub fn work_dir_used(work: &Path) -> io::Result<bool> {
    match fs::read_dir(work) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io::Error::other(format!("Cannot list {}: {e}", work.display()))),
    }
}

/// Makes `work`, a server's working directory, if it is missing. Refuses
/// a link and, on Unix, a directory of another user or one others can
/// open.
pub fn work_dir_ready(work: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(work) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let refused = || io::Error::other(format!("{} must be a directory of this user's with mode 0700, not a link.", work.display()));
    let meta = work.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(refused());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o700 {
            return Err(refused());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(refused());
        }
        windows::protect(work, true)?;
    }
    Ok(())
}

/// Removes the empty `.run-*` directories that processes of earlier
/// collab versions left after a crash.
fn remove_old_runs(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(|n| n.starts_with(".run-")) {
            let _ = fs::remove_dir(entry.path());
        }
    }
}

/// Held while a change writes. A child forked meanwhile shares the open
/// file until its exec, so the drop unlocks before it closes.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Reports another change at once; it does not wait.
fn lock(dir: &Path) -> io::Result<Lock> {
    let file = File::options().create(true).truncate(false).read(true).write(true).open(dir.join(".lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(io::Error::other("Another change to MCP server settings is running. Try again.")),
        Err(std::fs::TryLockError::Error(e)) => Err(io::Error::other(format!("Cannot lock MCP server settings: {e}"))),
    }
}

fn settings_dir(dir: &Path) -> io::Result<bool> {
    let error = || io::Error::other("MCP settings require a private directory, not a link.");
    let meta = match dir.symlink_metadata() {
        Ok(meta) if meta.is_dir() => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        _ => return Err(error()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(error());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(error());
        }
    }
    Ok(true)
}

#[cfg(unix)]
fn protect(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
pub(crate) fn protect(path: &Path) -> io::Result<()> {
    windows::protect(path, false)
}

#[cfg(not(any(unix, windows)))]
fn protect(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Cannot save a private MCP credential on this platform."))
}

/// Hash all approved fields, regardless of the server's object key order.
pub fn fingerprint(tool: &Tool) -> String {
    let mut definition = Value::Array(vec![Value::String(tool.name.clone()), Value::String(tool.description.clone()), tool.input_schema.clone()]);
    definition.sort_all_objects();
    format!("{:x}", Sha256::digest(definition.to_string()))
}

/// Check an endpoint before discovery or use. Never include it in an error.
pub fn endpoint(address: &str) -> Result<&str, &'static str> {
    mcp::check_address(address)?;
    crate::harness::http::split(address).map(|(_, _, host, _, _)| host).map_err(|_| "Invalid MCP address.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_during_another_reports_it_without_waiting() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        save(&dir, "first", "https://example.invalid/mcp", None, &[]).unwrap();
        let held = lock(&dir).unwrap();
        let busy = "Another change to MCP server settings is running. Try again.";
        let error = save(&dir, "second", "https://example.invalid/mcp", None, &[]).unwrap_err();
        assert_eq!(error.to_string(), busy);
        assert_eq!(remove(&dir, "first").unwrap_err().to_string(), busy);
        drop(held);
        assert!(remove(&dir, "first").unwrap());
    }

    /// A fork shares the lock's open file until the child execs. The
    /// guard's drop still releases the lock at once.
    #[cfg(unix)]
    #[test]
    fn a_fork_holding_the_lock_file_does_not_block_the_next_change() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        save(&dir, "first", "https://example.invalid/mcp", None, &[]).unwrap();
        let guard = lock(&dir).unwrap();
        let (mut forked, signal) = io::pipe().unwrap();
        let child = std::thread::spawn(move || {
            let fd = signal.as_raw_fd();
            let mut cmd = std::process::Command::new("true");
            // SAFETY: write and nanosleep are async-signal-safe.
            unsafe {
                cmd.pre_exec(move || {
                    libc::write(fd, b"x".as_ptr().cast(), 1);
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    Ok(())
                });
            }
            cmd.status().unwrap()
        });
        forked.read_exact(&mut [0]).unwrap();
        drop(guard);
        save(&dir, "second", "https://example.invalid/mcp", None, &[]).unwrap();
        assert!(child.join().unwrap().success());
    }

    fn peek() -> Tool {
        Tool { name: "peek".to_owned(), description: "Look".to_owned(), input_schema: serde_json::json!({"type": "object"}) }
    }

    #[test]
    fn a_remote_record_keeps_the_fields_it_had() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        save(&dir, "remote", "https://example.invalid/mcp", None, &[peek()]).unwrap();
        let record: serde_json::Map<String, Value> = serde_json::from_slice(&fs::read(dir.join("remote.json")).unwrap()).unwrap();
        assert_eq!(record.keys().collect::<Vec<_>>(), ["v", "protocol", "id", "address", "tools", "authenticated"]);
        assert_eq!(record["v"], 1);
    }

    /// An absolute program path on each platform.
    fn program() -> String {
        std::env::current_exe().unwrap().into_os_string().into_string().unwrap()
    }

    #[test]
    fn a_record_read_would_refuse_is_never_written() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let values = vec![("FAKE_KEY".to_owned(), "fake-value".to_owned())];
        // each tool fits a server's answer; their record with fingerprints and indents does not
        let wide = |i: usize| Tool { name: format!("t{i}"), description: "a".repeat(mcp::BODY_MAX / 3), input_schema: serde_json::json!({"type": "object"}) };
        let many: Vec<_> = (0..=mcp::TOOLS_MAX).map(|i| Tool { name: format!("t{i}"), ..peek() }).collect();
        assert!(save(&dir, "remote", "https://example.invalid/mcp", None, &many).is_err());
        for tools in [(0..3).map(wide).collect::<Vec<_>>(), many] {
            assert!(save_stdio(&dir, "local", &program(), &[], &values, &tools).is_err());
            let left: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != ".lock").collect();
            assert!(left.is_empty(), "{left:?}");
        }
    }

    #[test]
    fn a_local_record_holds_its_approved_definitions_and_its_values_apart() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let args = vec!["--path".to_owned(), "memory://".to_owned()];
        let values = vec![("FAKE_KEY".to_owned(), "fake-value".to_owned())];
        save_stdio(&dir, "local", &program(), &args, &values, &[peek()]).unwrap();
        let server = read(&dir, "local").unwrap().unwrap();
        assert_eq!(server.command(), Some((program().as_str(), args.as_slice())));
        assert_eq!(server.definitions(), [peek()]);
        assert_eq!(server.env_names(), ["FAKE_KEY"]);
        assert_eq!(env(&dir, "local", &server).unwrap(), values);
        let path = dir.join("local.json");
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("fake-value") && !text.contains("address"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.join("local.env")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a definition that is not the approved one
        let mut record: Value = serde_json::from_str(&text).unwrap();
        record["definitions"][0]["description"] = "Look and write".into();
        fs::write(&path, record.to_string()).unwrap();
        assert!(read(&dir, "local").err().unwrap().to_string().contains("not the approved ones"));
        // a record past BODY_MAX is not read
        fs::write(&path, format!("{text}{}", " ".repeat(mcp::BODY_MAX))).unwrap();
        assert!(read(&dir, "local").is_err());
        for broken in
            [serde_json::json!({"command": "fake-server"}), serde_json::json!({"address": "https://example.invalid/mcp"}), serde_json::json!({"v": 1})]
        {
            let mut record: Value = serde_json::from_str(&text).unwrap();
            record.as_object_mut().unwrap().extend(broken.as_object().unwrap().clone());
            fs::write(&path, record.to_string()).unwrap();
            assert!(read(&dir, "local").is_err(), "{broken}");
        }
        assert!(remove(&dir, "local").unwrap());
        assert!(!dir.join("local.env").exists());
    }

    /// `remove` deletes the server's working directory only when it is
    /// empty: a process may still use its files. `add` deletes the empty
    /// `.run-*` directories that earlier versions left.
    #[test]
    fn remove_keeps_a_working_directory_with_files_and_add_deletes_empty_old_ones() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        private_dir(&dir).unwrap();
        for old in [".run-empty", ".run-full"] {
            fs::create_dir(dir.join(old)).unwrap();
        }
        fs::write(dir.join(".run-full/kept"), "").unwrap();
        save_stdio(&dir, "local", &program(), &[], &[], &[peek()]).unwrap();
        assert!(!dir.join(".run-empty").exists() && dir.join(".run-full/kept").exists());
        let work = work_dir(&dir, "local");
        work_dir_ready(&work).unwrap();
        fs::write(work.join("data"), "kept").unwrap();
        assert!(remove(&dir, "local").unwrap());
        assert_eq!(fs::read_to_string(work.join("data")).unwrap(), "kept");
        // with no record too
        assert!(!remove(&dir, "local").unwrap());
        assert!(work.join("data").exists());
        fs::remove_file(work.join("data")).unwrap();
        assert!(!remove(&dir, "local").unwrap());
        assert!(!work.exists());
    }

    /// A working directory that others can open, or a link, starts nothing.
    #[cfg(unix)]
    #[test]
    fn a_working_directory_must_be_the_users_with_mode_0700() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let work = home.path().join("local.run");
        work_dir_ready(&work).unwrap();
        assert_eq!(fs::metadata(&work).unwrap().permissions().mode() & 0o777, 0o700);
        for mode in [0o755, 0o300] {
            fs::set_permissions(&work, fs::Permissions::from_mode(mode)).unwrap();
            assert!(work_dir_ready(&work).unwrap_err().to_string().contains("mode 0700"), "{mode:o}");
        }
        // one collab cannot list may hold files
        assert!(work_dir_used(&work).is_err());
        fs::set_permissions(&work, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!work_dir_used(&work).unwrap());
        let link = home.path().join("link.run");
        std::os::unix::fs::symlink(&work, &link).unwrap();
        assert!(work_dir_ready(&link).is_err());
    }

    #[test]
    fn mcp_credentials_use_the_bearer_token_alphabet() {
        assert!(valid_token("a-Z_0.~+/=="));
        for invalid in ["", "=", "a=b", "a b", "a\r\nb", "a\"b", "a\\b"] {
            assert!(!valid_token(invalid));
        }
    }

    #[test]
    fn mcp_settings_ignore_repository_files_and_report_unknown_formats() {
        let disk = tempfile::tempdir().unwrap();
        let repo = disk.path().join("repo/mcp");
        let home = disk.path().join("home/mcp");
        save(&repo, "fixture", "https://example.invalid/mcp", None, &[]).unwrap();
        assert!(list(&home).unwrap().is_empty());
        save(&home, "fixture", "https://example.invalid/mcp", None, &[]).unwrap();
        fs::write(home.join("unpublished.tmp"), "{").unwrap();
        assert_eq!(list(&home).unwrap().len(), 1);
        let path = home.join("fixture.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (field, value) in [("v", serde_json::json!(2)), ("protocol", serde_json::json!("unknown"))] {
            let previous = std::mem::replace(&mut record[field], value);
            fs::write(&path, record.to_string()).unwrap();
            let error = read(&home, "fixture").err().unwrap();
            assert!(error.to_string().contains("Unsupported"));
            record[field] = previous;
        }
        for name in ["collab", "../escape", "Bad", "", "nul"] {
            assert!(save(&home, name, "https://example.invalid", None, &[]).is_err());
        }
    }

    #[test]
    fn mcp_credentials_are_private_and_bound_to_one_registration() {
        let home = tempfile::tempdir().unwrap();
        let dir = &home.path().join("mcp");
        let endpoint = "https://example.invalid/mcp/private-path";
        let credential = "fake-first";
        save(dir, "fixture", endpoint, Some(credential), &[]).unwrap();
        let first = read(dir, "fixture").unwrap().unwrap();
        let record = fs::read_to_string(dir.join("fixture.json")).unwrap();
        assert!(!record.contains(credential));
        let secret = dir.join("fixture.token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&secret).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(token(dir, "fixture", &first).unwrap().as_deref(), Some(credential));
        assert!(save(dir, "fixture", endpoint, None, &[]).is_err());
        assert!(remove(dir, "fixture").unwrap());
        assert!(!secret.exists());
        save(dir, "fixture", endpoint, Some("fake-second"), &[]).unwrap();
        let second = read(dir, "fixture").unwrap().unwrap();
        assert_ne!(first.registration(), second.registration());
        let error = token(dir, "fixture", &first).unwrap_err().to_string();
        assert!(!error.contains("fake-second") && !error.contains("private-path"));
        assert_eq!(token(dir, "fixture", &second).unwrap().as_deref(), Some("fake-second"));
    }

    #[test]
    fn mcp_endpoints_accept_tls_and_loopback_only_without_credentials_or_suffixes() {
        assert_eq!(endpoint("https://example.invalid:8443/mcp"), Ok("example.invalid"));
        assert_eq!(endpoint("http://127.0.0.1:9000/mcp"), Ok("127.0.0.1"));
        assert_eq!(endpoint("http://[::1]:9000/mcp"), Ok("::1"));
        for (url, reason) in [
            ("https://fake-secret@example.invalid/mcp", "user name"),
            ("https://example.invalid/mcp?fake-secret", "query"),
            ("https://example.invalid/mcp#fake-secret", "fragment"),
            ("ftp://example.invalid/mcp/fake-secret", "https"),
            ("http://192.0.2.5/mcp/fake-secret", "loopback"),
            ("https://example.invalid:fake-secret/mcp", "port"),
        ] {
            let error = endpoint(url).unwrap_err();
            assert!(error.contains(reason));
            assert!(!error.contains("fake-secret"));
        }
    }

    #[test]
    fn mcp_fingerprint_tracks_the_definition_and_ignores_object_key_order() {
        let parse = |s: &str| serde_json::from_str::<Tool>(s).unwrap();
        let a = parse(r#"{"name":"one","description":"Find one","inputSchema":{"type":"object","properties":{"x":{"type":"string","title":"X"}}}}"#);
        let b = parse(r#"{"inputSchema":{"properties":{"x":{"title":"X","type":"string"}},"type":"object"},"description":"Find one","name":"one"}"#);
        assert_eq!(fingerprint(&a), fingerprint(&b));
        for change in [
            |t: Tool| Tool { name: "two".to_owned(), ..t },
            |t: Tool| Tool { description: "Find two".to_owned(), ..t },
            |t: Tool| Tool { input_schema: serde_json::json!({}), ..t },
        ] {
            assert_ne!(fingerprint(&a), fingerprint(&change(a.clone())));
        }
    }
}
