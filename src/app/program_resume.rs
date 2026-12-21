use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

const MAX_REPORT: usize = 2048;

/// The pane's OSC 7577 token. Do not implement Debug or include it in errors.
pub struct ResumeToken(String);

impl ResumeToken {
    pub const ENV: &str = "OSC7577_TOKEN";

    pub fn new(value: OsString) -> Option<Self> {
        let value = value.into_string().ok()?;
        ((22..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))).then_some(Self(value))
    }

    /// Pass the token only to the direct replacement of this Collab process.
    pub fn for_restart(&self, collab: &mut Command) {
        collab.env(Self::ENV, &self.0);
    }

    pub(super) fn report(&self, root: &Path) -> Result<String, &'static str> {
        let exe = crate::platform::paths::exe().map_err(|_| "executable path unavailable")?;
        self.registration(&exe, root, std::process::id(), now())
    }

    fn registration(&self, exe: &Path, root: &Path, pid: u32, time: u64) -> Result<String, &'static str> {
        let exe = path_text(exe)?;
        let root = path_text(root)?;
        let mut body = format!("pid={pid}:time={time}:argv=");
        crate::text::base64(exe, &mut body);
        body.push(',');
        crate::text::base64("up", &mut body);
        body.push(',');
        crate::text::base64(root, &mut body);
        body.push_str(":cwd=");
        crate::text::base64(root, &mut body);
        self.frame(body)
    }

    pub(super) fn clear(&self) -> Result<String, &'static str> {
        self.frame(format!("pid={}:time={}:clear=1", std::process::id(), now()))
    }

    fn frame(&self, body: String) -> Result<String, &'static str> {
        const PREFIX: &str = "\x1b]7577;";
        const MAC: &str = ":mac=";
        const END: &str = "\x1b\\";
        if PREFIX.len() + body.len() + MAC.len() + 64 + END.len() > MAX_REPORT {
            return Err("report exceeds 2048 bytes");
        }
        let digest = Sha256::new().chain_update(body.as_bytes()).chain_update(b":").chain_update(self.0.as_bytes()).finalize();
        let mut report = format!("{PREFIX}{body}{MAC}");
        for b in digest {
            let _ = write!(report, "{b:02x}");
        }
        report.push_str(END);
        Ok(report)
    }
}

fn path_text(path: &Path) -> Result<&str, &'static str> {
    if !path.is_absolute() {
        return Err("path is not absolute");
    }
    let text = path.to_str().ok_or("path is not UTF-8")?;
    if text.chars().any(char::is_control) {
        return Err("path contains a control character");
    }
    Ok(text)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rex_clear_example() {
        let token = ResumeToken::new("dummy-token-replace-me".into()).unwrap();
        let report = token.frame("pid=74877:time=1795543200:clear=1".into()).unwrap();
        assert_eq!(report, "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\");
        assert!(!report.contains("dummy-token-replace-me"));
    }

    #[test]
    fn rejects_invalid_tokens_and_frames_larger_than_the_protocol_minimum() {
        assert!(ResumeToken::new("short".into()).is_none());
        assert!(ResumeToken::new("a".repeat(65).into()).is_none());
        assert!(ResumeToken::new("a secret with a space".into()).is_none());
        let token = ResumeToken::new("dummy-token-replace-me".into()).unwrap();
        let max_body = MAX_REPORT - 7 - 5 - 64 - 2;
        assert_eq!(token.frame("b".repeat(max_body)).unwrap().len(), MAX_REPORT);
        assert_eq!(token.frame("b".repeat(max_body + 1)).unwrap_err(), "report exceeds 2048 bytes");
    }

    #[cfg(unix)]
    #[test]
    fn registers_only_the_executable_up_and_repo_and_never_truncates_a_path() {
        use std::os::unix::ffi::OsStrExt;

        let token = ResumeToken::new("dummy-token-replace-me".into()).unwrap();
        let exe = Path::new("/app/collab");
        let report = token.registration(exe, Path::new("/my repo"), 72, 123).unwrap();
        assert!(report.starts_with("\x1b]7577;pid=72:time=123:argv=L2FwcC9jb2xsYWI=,dXA=,L215IHJlcG8=:cwd=L215IHJlcG8=:mac="));
        for (path, reason) in [
            (Path::new("relative"), "path is not absolute"),
            (Path::new("/private\nrepo"), "path contains a control character"),
            (Path::new(std::ffi::OsStr::from_bytes(b"/private/\xff")), "path is not UTF-8"),
            (Path::new(&format!("/{}", "private/".repeat(180))), "report exceeds 2048 bytes"),
        ] {
            assert_eq!(token.registration(exe, path, 72, 123).unwrap_err(), reason);
        }
    }
}
