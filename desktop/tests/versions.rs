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
