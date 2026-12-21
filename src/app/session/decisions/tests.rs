use super::*;
use crate::agents::Options;
use crate::app::{Instance, InstanceScreen};
use std::{fs, process::Command};

fn paths() -> (tempfile::TempDir, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = crate::platform::paths::canonical(&root).unwrap();
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(root, tmp.path().join("sock")) };
    (tmp, paths)
}

fn plain(paths: &Paths, decisions: Decisions<'_>) -> io::Result<bool> {
    let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
    Instance::prepare(paths.clone(), vec!["ann".into()], opts, true).start(InstanceScreen::Plain(decisions))?.stop().map(|outcome| outcome.restart)
}

fn needed(result: io::Result<bool>) -> NeedsDecision {
    *result.unwrap_err().into_inner().unwrap().downcast::<NeedsDecision>().unwrap()
}

fn git(paths: &Paths, args: &[&str]) {
    let result = Command::new("git").current_dir(&paths.root).args(args).output().unwrap();
    assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.stderr));
}

fn launch_file(paths: &Paths, command: &str) {
    fs::write(paths.root.join(".mcp.json"), serde_json::json!({"mcpServers":{"fixture":{"command":command}}}).to_string()).unwrap();
}

#[test]
fn plain_needs_setup_before_making_the_data_directory() {
    let (_tmp, paths) = paths();
    assert!(matches!(needed(plain(&paths, Decisions::default())), NeedsDecision::Setup));
    assert!(!paths.data.exists());
    assert!(!paths.root.join(".git").exists());
}

#[test]
fn plain_needs_the_first_commit_choice_after_setup() {
    let (_tmp, paths) = paths();
    let decisions = Decisions { setup: Some(SetupDecision::Claude), ..Decisions::default() };
    assert!(matches!(needed(plain(&paths, decisions)), NeedsDecision::FirstCommit(nocommit::Missing::Repository)));
    assert!(!paths.root.join(".git").exists());
    assert!(!paths.data.join(nocommit::SHARED).exists());

    let decisions = Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Exit), trust: None };
    assert!(!plain(&paths, decisions).unwrap());
    assert!(paths.data.is_dir());
    assert!(!paths.root.join(".git").exists());
    assert!(!paths.data.join(nocommit::SHARED).exists());
}

#[test]
fn plain_applies_the_first_commit_before_reporting_the_trust_need() {
    let (_tmp, paths) = paths();
    git(&paths, &["init", "-q"]);
    git(&paths, &["config", "user.name", "Test"]);
    git(&paths, &["config", "user.email", "test@example.invalid"]);
    git(&paths, &["config", "commit.gpgSign", "false"]);
    launch_file(&paths, "first");
    let decide = |trust| Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Create), trust };
    let NeedsDecision::Trust(review) = needed(plain(&paths, decide(None))) else { panic!("the trust need comes after the commit") };
    git(&paths, &["rev-parse", "--verify", "HEAD"]);
    assert!(review.can_trust());
    assert!(review.rows().iter().any(|row| row.detail == "MCP fixture: first"));
    assert!(!paths.data.join(crate::trust::FILE).exists());
    assert!(!plain(&paths, decide(Some(TrustDecision::Exit))).unwrap());
    assert!(!paths.data.join(crate::trust::FILE).exists());
}

#[test]
fn plain_needs_a_new_trust_choice_when_the_review_changes() {
    let (_tmp, paths) = paths();
    launch_file(&paths, "first");
    let decide = |trust| Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Shared), trust };
    let NeedsDecision::Trust(first) = needed(plain(&paths, decide(None))) else { panic!("the trust need follows the shared choice") };
    launch_file(&paths, "second");
    let NeedsDecision::Trust(second) = needed(plain(&paths, decide(Some(TrustDecision::Trust(&first))))) else { panic!("the changed review needs consent") };
    assert!(second.rows().iter().any(|row| row.detail == "MCP fixture: second"));
    assert!(!paths.data.join(crate::trust::FILE).exists());

    let stop = AtomicBool::new(false);
    let input = Input::Values { decisions: decide(Some(TrustDecision::Trust(&second))), stop: &stop };
    assert!(input.trust(&paths, None).unwrap());
    assert!(TrustReview::needed(&paths).is_none());
}

#[test]
fn a_stopped_project_does_not_save_an_approved_review() {
    let (_tmp, paths) = paths();
    launch_file(&paths, "first");
    let review = TrustReview::needed(&paths).unwrap();
    let decisions = Decisions { trust: Some(TrustDecision::Trust(&review)), ..Decisions::default() };
    let stop = AtomicBool::new(true);
    let input = Input::Values { decisions, stop: &stop };
    assert_eq!(input.trust(&paths, None).unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(!paths.data.join(crate::trust::FILE).exists());
}

#[test]
fn plain_refuses_trust_when_the_review_cannot_offer_it() {
    let (_tmp, paths) = paths();
    paths.make_data().unwrap();
    let record = paths.data.join(crate::trust::FILE);
    fs::write(&record, "invalid\n").unwrap();
    let decide = |trust| Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Shared), trust };
    let NeedsDecision::Trust(review) = needed(plain(&paths, decide(None))) else { panic!("the trust record cannot be read") };
    assert!(!review.can_trust());
    let error = plain(&paths, decide(Some(TrustDecision::Trust(&review)))).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read_to_string(record).unwrap(), "invalid\n");
}
