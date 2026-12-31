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

use std::fs;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde_json::value::RawValue;
use stoolap::Database;

use super::*;
use crate::platform::paths::Paths;
use crate::runtime::server::Local;
use crate::store::{self, Session};

const LOCK: &str = "[[package]]\nname = \"dep\"\nsource = \"registry+x\"\n\n[[package]]\nname = \"app\"\n";

#[test]
fn a_scratch_warning_explains_the_quota_error() {
    let body = scratch_warning(scratch::FreeSpace { bytes: 0, quota_limited: true }, "project list");
    assert!(body.contains("A write can fail with `Disk quota exceeded` while `df` shows free space. Free space before you start the same build again."));
    assert!(body.ends_with("Run `collab scratch` to see what uses space.\n\nproject list"));
}

#[test]
fn a_scratch_warning_repeats_only_after_a_recovery() {
    let mut watch = ScratchWatch::default();
    let free = |bytes| Some(scratch::FreeSpace { bytes, quota_limited: true });
    let mut seen = Vec::new();
    for space in [free(scratch::WARN_FREE - 1), free(0), None, free(0), free(scratch::WARN_FREE), free(0)] {
        watch.sample(space, |free| {
            seen.push(free.bytes);
            true
        });
    }
    assert_eq!(seen, [scratch::WARN_FREE - 1, 0]);
}

struct Bed {
    paths: Paths,
    hub: Arc<Hub>,
    // Drop the database before removing its directory.
    tmp: tempfile::TempDir,
}

impl Bed {
    fn new() -> Self {
        // SAFETY: nextest gives each test its own process, and no thread
        // of this one runs yet.
        unsafe { std::env::remove_var(TARGET_VAR) };
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        fs::create_dir_all(paths.data.join("worktrees/ann")).unwrap();
        fs::write(paths.data.join("worktrees/ann/Cargo.lock"), LOCK).unwrap();
        Self { paths, hub, tmp }
    }

    /// Sets build-dir: the build root.
    fn root(&self) -> PathBuf {
        let base = self.tmp.path().join("ram");
        fs::create_dir_all(&base).unwrap();
        fs::write(self.paths.data.join(crate::platform::scratch::BUILD_FILE), base.to_str().unwrap()).unwrap();
        build_root(&self.paths.data).unwrap().unwrap()
    }

    fn merge(&self) {
        after_merge(self.hub.clone(), &self.paths.data, "ann", || false);
    }

    fn archives(&self) -> usize {
        self.archives_in(&DEBUG)
    }

    fn archives_in(&self, root: &Root) -> usize {
        let Some(Ok(dir)) = archive_dir(&self.paths.data, root.folder) else { panic!("no archive directory") };
        fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().is_file()).count()
    }
}

/// A build of the outside crate and the member's own.
fn build(target: &Path) {
    for unit in ["dep/1", "app/1"] {
        let unit = target.join("debug/build").join(unit);
        fs::create_dir_all(&unit).unwrap();
        fs::write(unit.join("lib"), "x").unwrap();
    }
}

fn until(done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "it did not end");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_merge_archives_the_target_and_the_next_claim_fills_it() {
    let bed = Bed::new();
    let target = bed.root().join("ann/target");
    let mut ann = Local::join(bed.hub.clone(), &bed.paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let mut call = |tool: &str, args: &str| {
        let (text, err) = ann.call(tool, Some(&RawValue::from_string(args.into()).unwrap()), "c", &go);
        assert!(!err, "{text}");
    };
    // a turn that runs keeps its target; the merge does not wait for it
    build(&target);
    bed.hub.set_doing("ann", "Bash cargo build", Some(Instant::now()));
    let start = Instant::now();
    bed.merge();
    assert!(start.elapsed() < Duration::from_millis(500));
    std::thread::sleep(Duration::from_millis(300));
    assert!(target.is_dir() && bed.archives() == 0);
    bed.hub.set_doing("ann", "idle", None);
    until(|| !target.exists() && !target.with_extension("pack").exists());
    assert_eq!(bed.archives(), 1);
    // the claim fills it with the outside crate alone
    call("task", r#"{"title":"x"}"#);
    call("claim", r#"{"id":1}"#);
    until(|| target.exists());
    assert!(target.join("debug/build/dep/1/lib").is_file() && !target.join("debug/build/app").exists());
    // a member with a task in hand keeps its target
    bed.merge();
    std::thread::sleep(Duration::from_millis(300));
    assert!(target.is_dir());
}

#[test]
fn a_release_root_goes_only_to_a_member_that_built_in_it() {
    let bed = Bed::new();
    let target = bed.root().join("ann/target");
    let release = target.join("release/build/dep/1");
    let merge = || {
        bed.merge();
        until(|| !target.exists() && !target.with_extension("pack").exists());
    };
    let fill = || {
        after_claim(&bed.hub, &bed.paths.data, "ann");
        until(|| target.exists() && bed.hub.start_fill("ann").is_some());
        bed.hub.end_fill("ann");
    };
    // cargo built both roots
    build(&target);
    fs::create_dir_all(&release).unwrap();
    fs::write(release.join("lib"), "x").unwrap();
    fs::write(target.join("release/.cargo-lock"), "").unwrap();
    merge();
    assert_eq!((bed.archives(), bed.archives_in(&RELEASE)), (1, 1));
    fill();
    assert!(target.join("debug/build/dep/1/lib").is_file() && release.join("lib").is_file());
    // it did not build in the filled root: the next fill leaves it out,
    // and the archive stays for others
    merge();
    fill();
    assert!(target.join("debug/build/dep/1/lib").is_file() && !target.join("release").exists());
    assert_eq!((bed.archives(), bed.archives_in(&RELEASE)), (1, 1));
}

#[test]
fn a_target_the_member_names_itself_is_not_filled() {
    let bed = Bed::new();
    let target = bed.root().join("ann/target");
    build(&target);
    bed.merge();
    until(|| !target.exists() && !target.with_extension("pack").exists());
    let env = bed.paths.data.join("env");
    fs::create_dir_all(&env).unwrap();
    fs::write(env.join("ann"), "CARGO_TARGET_DIR=/elsewhere\n").unwrap();
    after_claim(&bed.hub, &bed.paths.data, "ann");
    // no fill started: this one can
    assert!(bed.hub.start_fill("ann").is_some());
    bed.hub.end_fill("ann");
    fs::remove_file(env.join("ann")).unwrap();
    after_claim(&bed.hub, &bed.paths.data, "ann");
    until(|| target.exists());
}

#[test]
fn without_a_build_root_or_a_lock_file_there_is_no_archive() {
    let bed = Bed::new();
    let made = bed.paths.data.join("collab");
    let all = || {
        remove_parts(bed.tmp.path(), &bed.paths.data);
        bed.merge();
        after_claim(&bed.hub, &bed.paths.data, "ann");
        assert!(bed.hub.start_fill("ann").is_some(), "a fill runs");
        bed.hub.end_fill("ann");
    };
    all();
    assert!(!made.exists());
    fs::remove_file(bed.paths.data.join("worktrees/ann/Cargo.lock")).unwrap();
    let target = bed.root().join("ann/target");
    build(&target);
    all();
    // the target goes as before
    until(|| !target.exists());
    assert!(!made.exists());
}

#[test]
fn a_stop_reaches_the_fill_of_the_member_it_names() {
    let bed = Bed::new();
    let ann = bed.hub.start_fill("ann").unwrap();
    let bob = bed.hub.start_fill("bob").unwrap();
    assert!(bed.hub.start_fill("ann").is_none());
    bed.hub.stop_fills(&["ann".into()]);
    assert!(ann.load(Ordering::Acquire) && !bob.load(Ordering::Acquire));
    bed.hub.stop_fills(&["all".into()]);
    assert!(bob.load(Ordering::Acquire));
    bed.hub.end_fill("ann");
    assert!(!bed.hub.start_fill("ann").unwrap().load(Ordering::Acquire));
}

#[test]
fn a_start_removes_what_a_crash_left() {
    let bed = Bed::new();
    let root = bed.root();
    fs::write(bed.tmp.path().join("Cargo.lock"), LOCK).unwrap();
    for dir in ["ann/target", "ann/target.pack", "bob/target.fill"] {
        build(&root.join(dir));
    }
    let Some(Ok(archive)) = archive_dir(&bed.paths.data, &[]) else { panic!("no archive directory") };
    fs::write(archive.join(".new-1"), "x").unwrap();
    fs::write(archive.join("kept"), "x").unwrap();
    remove_parts(bed.tmp.path(), &bed.paths.data);
    assert!(root.join("ann/target").is_dir());
    assert!(!root.join("ann/target.pack").exists() && !root.join("bob/target.fill").exists());
    assert_eq!(bed.archives(), 1);
}
