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

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::mcp::{self, Tool};

#[cfg(windows)]
mod windows;

const FORMAT: u32 = 1;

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
    pub address: String,
    tools: Vec<String>,
    authenticated: bool,
}

impl Server {
    pub fn allows(&self, tool: &Tool) -> bool {
        self.tools.contains(&fingerprint(tool))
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
    let file = match fs::read(dir.join(format!("{name}.json"))) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(io::Error::other(format!("Cannot read MCP settings for {name}."))),
    };
    let server: Server = serde_json::from_slice(&file).map_err(|_| io::Error::other(format!("Invalid MCP settings for {name}.")))?;
    if server.v != FORMAT || server.protocol != mcp::PROTOCOL {
        return Err(io::Error::other(format!("Unsupported MCP settings or protocol version for {name}.")));
    }
    endpoint(&server.address).map_err(io::Error::other)?;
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

/// Publish the settings last. The caller has already shown the tools and asked.
pub fn save(dir: &Path, name: &str, address: &str, token: Option<&str>, tools: &[Tool]) -> io::Result<()> {
    checked_name(name)?;
    endpoint(address).map_err(io::Error::other)?;
    if token.is_some_and(|t| !valid_token(t)) {
        return Err(io::Error::other("Enter one valid MCP bearer token."));
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    settings_dir(dir)?;
    #[cfg(windows)]
    windows::protect(dir, true)?;
    let _guard = lock(dir)?;
    let record = dir.join(format!("{name}.json"));
    if fs::symlink_metadata(&record).is_ok() {
        return Err(io::Error::other(format!("Remove MCP server {name} before adding it again.")));
    }
    let id = ring::rand::generate::<[u8; 16]>(&ring::rand::SystemRandom::new()).map_err(|_| io::Error::other("Cannot create the MCP registration ID."))?;
    let server = Server {
        v: FORMAT,
        protocol: mcp::PROTOCOL.to_owned(),
        id: format!("{:032x}", u128::from_be_bytes(id.expose())),
        address: address.to_owned(),
        tools: tools.iter().map(fingerprint).collect(),
        authenticated: token.is_some(),
    };
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut pending, &server)?;
    pending.as_file().sync_all()?;
    let secret = dir.join(format!("{name}.token"));
    if let Some(token) = token {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        protect(file.path())?;
        write!(file, "{}\n{token}", server.id)?;
        file.as_file().sync_all()?;
        file.persist(&secret).map_err(|_| io::Error::other(format!("Cannot save the MCP credential for {name}.")))?;
    }
    if pending.persist_noclobber(record).is_err() {
        if token.is_some() && fs::remove_file(secret).is_err() {
            return Err(io::Error::other(format!("Cannot save MCP server {name} or remove its unused credential.")));
        }
        return Err(io::Error::other(format!("Cannot save MCP server {name}.")));
    }
    Ok(())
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
    let credential =
        remove_if_exists("token").map_err(|_| io::Error::other(format!("MCP server {name} is inactive, but its credential could not be removed.")))?;
    Ok(removed || credential)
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
fn protect(path: &Path) -> io::Result<()> {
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
