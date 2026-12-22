use std::ffi::OsStr;
use std::path::Path;
use std::sync::OnceLock;

use collab::platform::{paths, search_path};
use tauri::{AppHandle, Manager};

#[derive(Clone, serde::Serialize)]
pub(super) struct Notice {
    resolved: String,
    found: String,
    bundled: Option<String>,
}

#[derive(Default)]
pub(super) struct Seen(pub(super) OnceLock<Notice>);

pub(super) fn publish(app: &AppHandle, path: &OsStr, bundled: &Path) {
    if let Some(notice) = detect(path, bundled, paths::user_home().as_deref())
        && app.state::<Seen>().0.set(notice).is_ok()
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || crate::transport::recent_changed(&handle));
    }
}

fn detect(path: &OsStr, bundled: &Path, home: Option<&Path>) -> Option<Notice> {
    let bundle_path = paths::canonical(bundled).ok()?;
    let (found, resolved) = search_path::terminal_cli(path)?;
    if resolved == bundle_path {
        return None;
    }
    let translocated = cfg!(target_os = "macos") && bundle_path.components().any(|part| part.as_os_str() == "AppTranslocation");
    Some(Notice {
        resolved: resolved.to_string_lossy().into_owned(),
        found: crate::recent::display_path(&found, home),
        bundled: (!translocated).then(|| bundle_path.to_string_lossy().into_owned()),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn finds_the_first_runnable_cli_without_mistaking_a_package_link_for_another_install() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let [standalone, link, directory, inert, package] = ["bin", "links", "folder", "inert", "package"].map(|part| home.join(part));
        for dir in [&standalone, &link, &directory, &inert, &package] {
            fs::create_dir(dir).unwrap();
        }
        let bundled = package.join("collab");
        let separate = standalone.join("collab");
        for file in [&separate, &bundled] {
            fs::write(file, b"same build").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::create_dir(directory.join("collab")).unwrap();
        fs::write(inert.join("collab"), b"not executable").unwrap();
        symlink(&bundled, link.join("first-link")).unwrap();
        symlink("first-link", link.join("collab")).unwrap();
        let find = |dirs| detect(&std::env::join_paths(dirs).unwrap(), &bundled, Some(home));
        let found = find([&directory, &inert, &standalone]).unwrap();
        assert_eq!(found.found, "~/bin/collab");
        assert_eq!(Path::new(&found.resolved), fs::canonicalize(separate).unwrap());
        assert!(find([&directory, &link, &standalone]).is_none());
        assert!(find([&directory, &inert, &home.join("absent")]).is_none());
    }
}
