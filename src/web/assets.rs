//! Validate a complete live-page package and render its install name.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use ring::digest;

use super::auth::{hex, unhex};
use crate::text::{NAME_CHARS, window_name};

const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_MANIFEST: usize = 65536;
pub(super) const INSTALL_MANIFEST: &str = "/assets/manifest.webmanifest";
pub(super) const MANIFEST_MIME: &str = "application/manifest+json";
pub(super) const APP_NAME: &str = "collab";

#[cfg(feature = "embedded-web")]
include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

pub struct Assets {
    pub(super) page: [u8; 32],
    files: BTreeMap<String, Vec<u8>>,
}

/// The folder's name, cut to the width of a title.
pub(crate) fn project_name(root: &Path) -> Option<String> {
    short_name(None, root)
}

fn short_name(name: Option<&str>, root: &Path) -> Option<String> {
    window_name(name, root).map(|name| name.chars().take(NAME_CHARS).collect::<String>().trim_end().to_owned())
}

/// The title of the project in `root` with the person's `/rename` name. An
/// installed app gets no `name`: it keeps the folder's.
pub(super) fn app_name(name: Option<&str>, root: &Path) -> String {
    short_name(name, root).map_or_else(|| APP_NAME.into(), |name| format!("{name} · {APP_NAME}"))
}

/// Fill the title and the install name in live.html without changing the verified package bytes.
pub(super) fn live_page<'a>(bytes: &'a [u8], title: &str, install: &str) -> Cow<'a, [u8]> {
    let Ok(html) = std::str::from_utf8(bytes) else { return Cow::Borrowed(bytes) };
    if title == APP_NAME && install == APP_NAME {
        return Cow::Borrowed(bytes);
    }
    let escape = |name: &str| name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let (title, install) = (escape(title), escape(install).replace('"', "&quot;"));
    Cow::Owned(
        html.replacen("<title>collab</title>", &format!("<title>{title}</title>"), 1)
            .replacen(
                "<meta name=\"apple-mobile-web-app-title\" content=\"collab\">",
                &format!("<meta name=\"apple-mobile-web-app-title\" content=\"{install}\">"),
                1,
            )
            .into_bytes(),
    )
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    let mut output = [0; 32];
    output.copy_from_slice(digest::digest(&digest::SHA256, bytes).as_ref());
    output
}

fn name(path: &str) -> bool {
    matches!(path, "live.html" | "licenses.txt")
        || path.strip_prefix("assets/").is_some_and(|file| {
            !file.is_empty() && !file.starts_with('.') && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

fn entries(manifest: &[u8]) -> io::Result<BTreeMap<&str, [u8; 32]>> {
    if manifest.len() > MAX_MANIFEST || !manifest.ends_with(b"\n") {
        return Err(invalid("Invalid web package manifest."));
    }
    let text = std::str::from_utf8(manifest).map_err(|_| invalid("The web package manifest is not UTF-8."))?;
    let mut entries = BTreeMap::new();
    let mut last = "";
    for line in text.split_terminator('\n') {
        let (hash, path) = line.split_once("  ").ok_or_else(|| invalid("Invalid web package manifest entry."))?;
        if !name(path) || path <= last || entries.len() >= MAX_FILES {
            return Err(invalid("Unexpected, repeated or unordered path in the web package manifest."));
        }
        entries.insert(path, unhex(hash).ok_or_else(|| invalid("Invalid web package digest."))?);
        last = path;
    }
    if !entries.contains_key("live.html") || !entries.contains_key("licenses.txt") {
        return Err(invalid("The web package is missing its page or license file."));
    }
    Ok(entries)
}

impl Assets {
    #[cfg(feature = "embedded-web")]
    pub(crate) fn published() -> io::Result<Self> {
        Self::embedded(MANIFEST, FILES)
    }

    /// Load compiled-in assets. This path cannot read a disk package.
    pub fn embedded(manifest: &[u8], files: &[(&str, &[u8])]) -> io::Result<Self> {
        let expected = entries(manifest)?;
        let mut total = 0usize;
        let mut checked = BTreeMap::new();
        for &(path, bytes) in files {
            total = total.checked_add(bytes.len()).ok_or_else(|| invalid("The web package is too large."))?;
            if total > MAX_BYTES || expected.get(path) != Some(&sha(bytes)) || checked.contains_key(path) {
                return Err(invalid("Invalid embedded web package asset."));
            }
            checked.insert(path.to_owned(), bytes.to_vec());
        }
        if expected.len() != checked.len() {
            return Err(invalid("Incomplete embedded web package."));
        }
        Ok(Self { page: sha(manifest), files: checked })
    }

    /// Load from a private development directory. Published builds do not compile this method.
    #[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
    pub fn from_disk(dir: &std::path::Path) -> io::Result<Self> {
        use std::collections::BTreeSet;
        use std::io::Read as _;

        fn read(path: &std::path::Path, limit: usize) -> io::Result<Vec<u8>> {
            let file = crate::platform::files::open_owned(path, false, false)?;
            if file.metadata()?.len() > limit as u64 {
                return Err(invalid("The web package is too large."));
            }
            let mut bytes = Vec::new();
            file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() <= limit { Ok(bytes) } else { Err(invalid("The web package is too large.")) }
        }

        crate::platform::files::check_private_dir(dir)?;
        let manifest = read(&dir.join("SHA256SUMS"), MAX_MANIFEST)?;
        let expected = entries(&manifest)?;
        let mut names = BTreeSet::new();
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let entry = item.file_name().into_string().map_err(|_| invalid("Invalid web package filename."))?;
            match entry.as_str() {
                "SHA256SUMS" => {}
                "assets" if expected.keys().any(|path| path.starts_with("assets/")) => {
                    let _assets = crate::platform::files::open_owned(&item.path(), true, true)?;
                    for asset in std::fs::read_dir(item.path())? {
                        let asset = asset?.file_name().into_string().map_err(|_| invalid("Invalid web asset filename."))?;
                        let path = format!("assets/{asset}");
                        if !expected.contains_key(path.as_str()) {
                            return Err(invalid("The web package has an unlisted asset."));
                        }
                        names.insert(path);
                    }
                }
                _ if expected.contains_key(entry.as_str()) => {
                    names.insert(entry);
                }
                _ => return Err(invalid("The web package has an unlisted file.")),
            }
        }
        if expected.len() != names.len() {
            return Err(invalid("The web package is missing a listed file."));
        }
        let mut left = MAX_BYTES;
        let mut files = BTreeMap::new();
        for (path, hash) in expected {
            let content = read(&dir.join(path), left)?;
            if sha(&content) != hash {
                return Err(invalid("The web package asset does not match its digest."));
            }
            left -= content.len();
            files.insert(path.to_owned(), content);
        }
        Ok(Self { page: sha(&manifest), files })
    }

    pub(super) fn hash(&self) -> String {
        hex(&self.page)
    }

    pub(super) fn install_manifest(&self, name: &str) -> Option<Vec<u8>> {
        let (_, bytes) = self.serve(INSTALL_MANIFEST)?;
        let mut manifest: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(bytes).ok()?;
        manifest.insert("name".into(), name.into());
        manifest.insert("short_name".into(), name.into());
        serde_json::to_vec(&manifest).ok()
    }

    pub(super) fn serve(&self, url: &str) -> Option<(&'static str, &[u8])> {
        let path = match url {
            "/" => "live.html",
            "/favicon.ico" => "assets/favicon.svg",
            _ => url.strip_prefix('/')?,
        };
        let bytes = self.files.get(path)?;
        let mime = match path.rsplit_once('.')?.1 {
            "html" => "text/html; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "txt" => "text/plain; charset=utf-8",
            "woff2" => "font/woff2",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "webmanifest" => MANIFEST_MIME,
            _ => "application/octet-stream",
        };
        Some((mime, bytes))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn install_names_drop_controls_and_bound_the_project_name() {
        assert_eq!(app_name(None, Path::new("/")), "collab");
        assert_eq!(app_name(None, Path::new("/private/\t\u{7f}")), "collab");
        let name = "é".repeat(42);
        assert_eq!(app_name(None, Path::new(&format!("/private/a\tb{name}"))), format!("ab{} · collab", "é".repeat(38)));
    }

    pub(in crate::web) fn fixture() -> (String, [(&'static str, &'static [u8]); 2]) {
        let files: [(&str, &[u8]); 2] =
            [("licenses.txt", b"License"), ("live.html", b"<title>collab</title>\n<meta name=\"apple-mobile-web-app-title\" content=\"collab\">")];
        (files.iter().map(|(path, bytes)| format!("{}  {path}\n", hex(&sha(bytes)))).collect(), files)
    }

    #[test]
    fn only_listed_embedded_bytes_can_be_served() {
        let (manifest, files) = fixture();
        let assets = Assets::embedded(manifest.as_bytes(), &files).unwrap();
        assert_eq!(assets.serve("/").map(|(_, body)| body), Some(files[1].1));
        assert!(assets.serve("/SHA256SUMS").is_none());
        for bad in [manifest.replace('\n', "\r\n"), format!("{manifest}{manifest}"), manifest.replace("live.html", "assets/../live.html")] {
            assert!(Assets::embedded(bad.as_bytes(), &files).is_err());
        }
    }

    #[test]
    fn the_favicon_alias_serves_the_verified_svg() {
        let (manifest, files) = fixture();
        let icon: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        let manifest = format!("{}  assets/favicon.svg\n{manifest}", hex(&sha(icon)));
        let assets = Assets::embedded(manifest.as_bytes(), &[("assets/favicon.svg", icon), files[0], files[1]]).unwrap();
        for path in ["/assets/favicon.svg", "/favicon.ico"] {
            assert_eq!(assets.serve(path), Some(("image/svg+xml", icon)));
        }
    }

    #[cfg(feature = "embedded-web")]
    #[test]
    fn the_published_page_links_the_embedded_favicon() {
        let assets = Assets::published().unwrap();
        let (_, html) = assets.serve("/").unwrap();
        assert!(std::str::from_utf8(html).unwrap().contains("href=\"/assets/favicon.svg\""));
        let (mime, svg) = assets.serve("/assets/favicon.svg").unwrap();
        assert_eq!(mime, "image/svg+xml");
        assert!(svg.starts_with(b"<svg"));
        assert_eq!(assets.serve("/favicon.ico"), Some((mime, svg)));
    }

    #[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
    #[test]
    fn disk_package_refuses_links_permissions_unlisted_or_changed_files() {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let (manifest, files) = fixture();
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.path().join("SHA256SUMS"), manifest).unwrap();
        fs::set_permissions(dir.path().join("SHA256SUMS"), fs::Permissions::from_mode(0o600)).unwrap();
        for (path, bytes) in files {
            fs::write(dir.path().join(path), bytes).unwrap();
            fs::set_permissions(dir.path().join(path), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let verified = Assets::from_disk(dir.path()).unwrap();
        let page = dir.path().join("live.html");
        fs::write(&page, "Changed").unwrap();
        assert_eq!(verified.serve("/").unwrap().1, files[1].1);
        assert!(Assets::from_disk(dir.path()).is_err());
        fs::write(&page, files[1].1).unwrap();
        let extra = dir.path().join("extra");
        fs::write(&extra, "unexpected").unwrap();
        assert!(Assets::from_disk(dir.path()).is_err());
        fs::remove_file(&extra).unwrap();
        fs::set_permissions(&page, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(Assets::from_disk(dir.path()).is_err());
        fs::remove_file(&page).unwrap();
        symlink(dir.path().join("licenses.txt"), page).unwrap();
        assert!(Assets::from_disk(dir.path()).is_err());
    }
}
