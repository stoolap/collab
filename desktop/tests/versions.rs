use toml::Value;

#[test]
fn the_desktop_and_cli_use_the_same_collab_and_shared_dependency_versions() {
    let cli: Value = toml::from_str(include_str!("../../Cargo.toml")).unwrap();
    assert_eq!(cli["package"]["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));

    let cli: Value = toml::from_str(include_str!("../../Cargo.lock")).unwrap();
    let desktop: Value = toml::from_str(include_str!("../Cargo.lock")).unwrap();
    let packages = desktop["package"].as_array().unwrap();
    for package in cli["package"].as_array().unwrap() {
        let mut matching =
            packages.iter().filter(|candidate| candidate["name"] == package["name"] && candidate.get("source") == package.get("source")).peekable();
        assert!(
            matching.peek().is_none() || matching.any(|candidate| candidate["version"] == package["version"]),
            "Desktop is missing CLI version {} {}",
            package["name"],
            package["version"]
        );
    }
}

/// No release has the terminal tab yet.
#[test]
fn no_package_or_workflow_turns_the_terminal_tab_on() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut folders = vec![root.join("package"), root.join("../.github/workflows")];
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let text = std::fs::read(&path).unwrap();
                assert!(!String::from_utf8_lossy(&text).contains("trial-console"), "{}", path.display());
                read += 1;
            }
        }
    }
    assert!(read > 5, "only {read} files");
    let manifest: Value = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    assert!(manifest["features"].get("default").is_none_or(|features| features.as_array().unwrap().is_empty()));
}

#[test]
fn the_desktop_updates_from_the_cli_repository() {
    let config: serde_json::Value = serde_json::from_str(include_str!("../updater.conf.json")).unwrap();
    let latest = format!("{}/releases/latest/download/latest.json", collab::update::REPO);
    assert_eq!(config["plugins"]["updater"]["endpoints"], serde_json::json!([latest]));
}

#[test]
fn tauri_javascript_and_rust_use_the_same_minor_version() {
    let js: serde_json::Value = serde_json::from_str(include_str!("../../web/package-lock.json")).unwrap();
    let js_version = js["packages"]["node_modules/@tauri-apps/api"]["version"].as_str().unwrap();
    assert_eq!(js["packages"][""]["dependencies"]["@tauri-apps/api"], js_version);
    let desktop: Value = toml::from_str(include_str!("../Cargo.lock")).unwrap();
    let rust_version =
        desktop["package"].as_array().unwrap().iter().find(|package| package["name"].as_str() == Some("tauri")).unwrap()["version"].as_str().unwrap();
    assert_eq!(js_version.split('.').take(2).collect::<Vec<_>>(), rust_version.split('.').take(2).collect::<Vec<_>>());
}
