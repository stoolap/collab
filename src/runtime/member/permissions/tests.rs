use super::*;

#[test]
fn an_allowed_rule_never_becomes_a_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    std::fs::create_dir(&paths.data).unwrap();
    let rules = ["Bash(cargo test:*)".to_owned(), "Bash(x\n--dangerously-skip-permissions)".to_owned()];
    keep_allowed(&paths, &rules).unwrap();
    assert_eq!(allowed(&paths), ["Bash(cargo test:*)"]);
    // one written in the file by hand
    std::fs::write(paths.data.join(ALLOWED), "Read\n--dangerously-skip-permissions\n").unwrap();
    assert_eq!(allowed(&paths), ["Read"]);
}

#[test]
fn reserved_permissions_stay_in_the_file_and_out_of_claude_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    std::fs::create_dir(&paths.data).unwrap();
    let file = paths.data.join(ALLOWED);
    std::fs::write(&file, "collab:future:permission\n").unwrap();
    keep_allowed(&paths, &[AGY_COMMANDS.to_owned(), format!(" {AGY_COMMANDS}")]).unwrap();
    assert!(!antigravity_commands_allowed(&paths.data));
    allow_antigravity_commands(&paths).unwrap();
    allow_antigravity_commands(&paths).unwrap();
    keep_allowed(&paths, &["Read".to_owned()]).unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), format!("collab:future:permission\n{AGY_COMMANDS}\nRead\n"));
    assert_eq!(allowed(&paths), ["Read"]);
    assert!(antigravity_commands_allowed(&paths.data));
}
