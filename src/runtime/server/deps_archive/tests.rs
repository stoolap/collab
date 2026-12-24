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

use std::cell::Cell;

use tempfile::TempDir;

use super::*;

const LOCK: &str = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "dep",
 "near",
]

[[package]]
name = "both"
version = "0.1.0"

[[package]]
name = "both"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "dep"
version = "0.1.0"
source = "git+file:///dep#0123"

[[package]]
name = "near"
version = "0.1.0"
"#;

/// `near` comes from outside here, and is the project's own in LOCK.
const DESK: &str = r#"version = 4

[[package]]
name = "desk"
version = "0.1.0"

[[package]]
name = "gui"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "near"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

const ROOM: &dyn Fn() -> Option<u64> = &|| Some(1 << 40);
const GO: &dyn Fn() -> bool = &|| false;

type Answer = Result<Option<String>, String>;

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A project with a lock file, an archive directory and a finished build.
struct Bed {
    top: TempDir,
}

impl Bed {
    fn new() -> Self {
        let bed = Self { top: tempfile::tempdir().unwrap() };
        put(&bed.at("tree/Cargo.lock"), LOCK);
        fs::create_dir(bed.at("archive")).unwrap();
        bed.build("built", &["app/a1", "near/n1", "both/b1", "dep/d1"]);
        bed
    }

    fn at(&self, path: &str) -> PathBuf {
        self.top.path().join(path)
    }

    fn build(&self, name: &str, units: &[&str]) {
        for unit in units {
            put(&self.at(name).join("debug/build").join(unit).join("out/lib.rlib"), unit);
        }
        put(&self.at(name).join("debug/app"), "binary");
    }

    fn store(&self, built: &str) -> Result<Option<String>, String> {
        store(&self.at("archive"), &self.at("tree"), &self.at(built), &DEBUG, GO)
    }

    fn fill(&self, target: &str) -> Result<Option<String>, String> {
        fill(&[(self.at("archive"), &DEBUG)], &self.at("tree"), &self.at(target), ROOM, GO)
    }

    fn archives(&self) -> Vec<String> {
        names(&self.at("archive")).into_iter().collect()
    }

    /// A second project below the first, with a lock file of its own, and
    /// a release build of both.
    fn nested(&self) {
        put(&self.at("tree/desk/Cargo.lock"), DESK);
        fs::create_dir(self.at("released")).unwrap();
        for unit in ["app/a1", "desk/k1", "dep/d1", "gui/g1", "near/n1"] {
            put(&self.at("built/release/build").join(unit).join("out/lib.rlib"), unit);
        }
    }

    fn store_release(&self) -> Answer {
        store(&self.at("released"), &self.at("tree"), &self.at("built"), &RELEASE, GO)
    }

    fn fill_both(&self, free: u64, stop: &dyn Fn() -> bool) -> Answer {
        let kept = [(self.at("archive"), &DEBUG), (self.at("released"), &RELEASE)];
        fill(&kept, &self.at("tree"), &self.at("target"), &|| Some(free), stop)
    }

    /// Neither `target` nor a part of a fill is there.
    fn untouched(&self) -> bool {
        !self.at("target").exists() && !self.at("target.fill").exists()
    }
}

#[test]
fn only_crates_from_outside_the_repository_go_through_the_archive() {
    let bed = Bed::new();
    assert_eq!(outside(LOCK), BTreeSet::from(["dep"]));
    assert!(bed.store("built").unwrap().unwrap().contains("1 units"));
    // an empty target takes it as an absent one does
    fs::create_dir(bed.at("target")).unwrap();
    assert!(bed.fill("target").unwrap().unwrap().starts_with("filled "));
    let unit = bed.at("target").join("debug/build").join("dep/d1/out/lib.rlib");
    assert_eq!(fs::read_to_string(&unit).unwrap(), "dep/d1");
    let time = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(time(&unit), time(&bed.at("built").join("debug/build").join("dep/d1/out/lib.rlib")));
    for own in ["debug/build/app", "debug/build/near", "debug/build/both", "debug/app", "../target.fill"] {
        assert!(!bed.at("target").join(own).exists(), "{own}");
    }
}

#[test]
fn an_archive_is_written_again_only_for_a_new_lock_file_or_more_units() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let first = bed.archives();
    // the same units, or a build that did not start from this archive
    assert_eq!(bed.store("built"), Ok(None));
    bed.build("other", &["dep/d2"]);
    assert_eq!(bed.store("other"), Ok(None));
    // one filled from it that has a unit more
    bed.fill("target").unwrap().unwrap();
    assert_eq!(bed.store("target"), Ok(None));
    bed.build("target", &["dep/d2"]);
    assert!(bed.store("target").unwrap().unwrap().contains("2 units"));
    assert_eq!(bed.archives().len(), 1);
    assert_ne!(bed.archives(), first);
    // the old archive still fills a target for a new lock file
    put(&bed.at("tree/Cargo.lock"), &LOCK.replace("0123", "4567"));
    assert!(bed.fill("next").unwrap().is_some());
    let old = bed.archives();
    assert!(bed.store("other").unwrap().is_some());
    assert_eq!(bed.archives().len(), 1);
    assert_ne!(bed.archives(), old);
}

#[test]
fn a_damaged_short_or_foreign_archive_goes_and_makes_no_target() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let archive = bed.at("archive").join(&bed.archives()[0]);
    let good = fs::read(&archive).unwrap();
    // an archive of this compiler that says it is another one
    let foreign = bed.at("archive").join(bed.archives()[0].replace(".tar", "0.tar"));
    for bad in [b"not an archive".to_vec(), good[..good.len() / 2].to_vec(), Vec::new()] {
        fs::write(&archive, bad).unwrap();
        assert!(bed.fill("target").unwrap_err().starts_with("removed "));
        assert!(bed.untouched() && bed.archives().is_empty());
    }
    fs::write(&foreign, &good).unwrap();
    assert!(bed.fill("target").unwrap_err().ends_with("it is not this archive"));
    assert!(bed.untouched() && bed.archives().is_empty());
}

#[test]
fn an_archive_with_the_list_name_of_before_the_roots_goes_and_is_written_again() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let archive = bed.at("archive").join(&bed.archives()[0]);
    fs::rename(bed.at("built").join(DEBUG.list()), bed.at("built/collab-archive")).unwrap();
    let mut tar = Command::new("tar");
    tar.args(["--zstd", "-cf"]).arg(&archive).arg("-C").arg(bed.at("built")).args(["collab-archive", "debug/build/dep/d1"]);
    assert!(tar.status().unwrap().success());
    assert!(bed.fill("target").unwrap_err().ends_with("it has no list"));
    assert!(bed.untouched() && bed.archives().is_empty());
    assert!(bed.store("built").unwrap().is_some());
    assert!(bed.fill("target").unwrap().is_some());
}

#[test]
fn the_release_archive_covers_the_lock_files_one_directory_below() {
    let bed = Bed::new();
    bed.nested();
    bed.store("built").unwrap().unwrap();
    assert!(bed.store_release().unwrap().unwrap().contains("2 units"));
    assert!(bed.fill_both(1 << 40, GO).unwrap().unwrap().contains("3 units"));
    let target = bed.at("target");
    // a name that either project has as its own is in no archive
    assert_eq!(names(&target.join("release/build")), BTreeSet::from(["dep".into(), "gui".into()]));
    assert_eq!(names(&target.join("debug/build")), BTreeSet::from(["dep".into()]));
    assert_eq!(names(&target), BTreeSet::from([DEBUG.list(), RELEASE.list(), "debug".into(), "release".into()]));
    // a fill alone is no use of the root; cargo's own files are
    assert!(!RELEASE.used(&target) && !RELEASE.used(&bed.at("none")));
    put(&target.join("release/.cargo-lock"), "");
    assert!(RELEASE.used(&target));
}

#[test]
fn a_damaged_release_archive_or_no_room_for_it_leaves_the_debug_fill() {
    let bed = Bed::new();
    bed.nested();
    bed.store("built").unwrap().unwrap();
    bed.store_release().unwrap().unwrap();
    let file = |dir: &str| names(&bed.at(dir)).pop_first().unwrap();
    let unpacked = |dir: &str| Name::parse(&file(dir)).unwrap().unpacked;
    let need = unpacked("archive") + unpacked("released") + CLEAN_BUILD;
    for (free, release) in [(need - 1, false), (need, true)] {
        assert!(bed.fill_both(free, GO).unwrap().is_some());
        assert!(bed.at("target/debug/build/dep").is_dir());
        assert_eq!(bed.at("target/release").exists(), release);
        fs::remove_dir_all(bed.at("target")).unwrap();
    }
    fs::copy(bed.at("archive").join(file("archive")), bed.at("released").join(file("released"))).unwrap();
    let line = bed.fill_both(need, GO).unwrap().unwrap();
    assert!(line.starts_with("filled ") && line.contains("; removed "), "{line}");
    assert_eq!(names(&bed.at("target")), BTreeSet::from([DEBUG.list(), "debug".into()]));
    assert!(names(&bed.at("released")).is_empty() && !bed.at("target.fill").exists());
}

#[test]
fn a_lock_file_below_that_cannot_be_read_stops_the_release_archive_alone() {
    let bed = Bed::new();
    bed.nested();
    let lock = bed.at("tree/desk/Cargo.lock");
    let named = |lines: &str| format!("{DESK}\n[[package]]\n{lines}\nsource = \"registry+x\"\n").into_bytes();
    // a name is a part of a path: each of these would reach another directory
    let names_bad = ["", ".", "..", "../..", "/", "gui/g1", "a b", "a\\\\b"].map(|n| named(&format!("name = \"{n}\"")));
    let bad =
        [b"".to_vec(), b"[[package]]\nnam".to_vec(), b"[[package]]\nname = \"\xff\"\n".to_vec(), named("name = \"gui\"\nname = \"desk\""), named("name = gui")];
    for bad in bad.into_iter().chain(names_bad) {
        fs::write(&lock, &bad).unwrap();
        let text = String::from_utf8_lossy(&bad);
        assert!(bed.store_release().unwrap_err().ends_with("desk/Cargo.lock is not a lock file"), "{text}");
        assert!(names(&bed.at("released")).is_empty(), "{text}");
    }
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert!(bed.store_release().is_err());
    assert!(names(&bed.at("released")).is_empty());
    assert!(bed.store("built").unwrap().is_some());
}

#[test]
fn a_damaged_top_lock_file_writes_no_archive() {
    let bed = Bed::new();
    for name in ["", ".."] {
        put(&bed.at("tree/Cargo.lock"), &format!("{LOCK}\n[[package]]\nname = \"{name}\"\nsource = \"registry+x\"\n"));
        assert!(bed.store("built").unwrap_err().ends_with("tree/Cargo.lock is not a lock file"));
        assert!(bed.archives().is_empty());
    }
}

#[test]
fn a_table_after_the_last_package_does_not_change_it() {
    let lock = format!("{LOCK}\n[[patch.unused]]\nname = \"other\"\nversion = \"0.1.0\"\nsource = \"registry+x\"\n");
    assert!(whole(&lock));
    assert_eq!(outside(&lock), BTreeSet::from(["dep"]));
}

#[test]
fn an_archive_whose_name_says_more_than_the_limit_goes_before_it_is_opened() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let good = bed.archives()[0].clone();
    let start = &good[..34];
    for size in [u64::MAX, DEBUG.limit + 1] {
        fs::copy(bed.at("archive").join(&good), bed.at("archive").join(format!("{start}{size}{SUFFIX}"))).unwrap();
        fs::remove_file(bed.at("archive").join(&good)).unwrap();
        assert!(bed.fill("target").unwrap_err().contains("over the limit"), "{size}");
        assert!(bed.untouched() && bed.archives().is_empty());
        bed.store("built").unwrap().unwrap();
    }
    // a size written another way is no archive's name
    for size in ["+5", "05", "18446744073709551616", ""] {
        assert_eq!(Name::parse(&format!("{start}{size}{SUFFIX}")), None, "{size}");
    }
}

#[test]
fn the_list_does_not_write_through_a_link() {
    for symbolic in [true, false] {
        let bed = Bed::new();
        put(&bed.at("mine"), "mine");
        let list = bed.at("built").join(DEBUG.list());
        if symbolic {
            std::os::unix::fs::symlink(bed.at("mine"), &list).unwrap();
        } else {
            fs::hard_link(bed.at("mine"), &list).unwrap();
        }
        bed.store("built").unwrap().unwrap();
        assert_eq!(fs::read_to_string(bed.at("mine")).unwrap(), "mine");
        assert!(bed.fill("target").unwrap().is_some());
    }
}

#[test]
fn an_archive_with_a_name_outside_the_target_writes_nothing_there() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let archive = bed.at("archive").join(&bed.archives()[0]);
    put(&bed.at("escape"), "x");
    let absolute = bed.at("escape");
    for name in ["../escape", absolute.to_str().unwrap()] {
        put(&bed.at("escape"), "x");
        let made = Command::new("tar").args(["--zstd", "-P", "-cf"]).arg(&archive).arg("-C").arg(bed.at("tree")).arg(name).status().unwrap();
        assert!(made.success());
        fs::remove_file(bed.at("escape")).unwrap();
        assert!(bed.fill("target").is_err(), "{name}");
        assert!(bed.untouched() && !bed.at("escape").exists(), "{name}");
    }
}

#[test]
fn a_target_in_use_or_too_little_room_stops_a_fill() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let archives = bed.archives();
    put(&bed.at("busy/debug/app"), "mine");
    assert_eq!(bed.fill("busy"), Ok(None));
    assert_eq!(fs::read_to_string(bed.at("busy/debug/app")).unwrap(), "mine");
    assert!(!bed.at("busy.fill").exists());
    let need = Name::parse(&archives[0]).unwrap().unpacked + CLEAN_BUILD;
    let room = |free: u64| fill(&[(bed.at("archive"), &DEBUG)], &bed.at("tree"), &bed.at("target"), &|| Some(free), GO);
    assert_eq!(room(need - 1), Ok(None));
    assert!(bed.untouched());
    // another claim fills it now
    fs::create_dir(bed.at("target.fill")).unwrap();
    assert_eq!(room(need), Ok(None));
    assert!(bed.at("target.fill").is_dir() && !bed.at("target").exists());
    fs::remove_dir(bed.at("target.fill")).unwrap();
    assert!(room(need).unwrap().is_some());
    assert_eq!(bed.archives(), archives);
}

#[test]
fn a_build_over_the_limit_leaves_no_archive_of_an_old_lock_file() {
    let bed = Bed::new();
    let within = |limit| store(&bed.at("archive"), &bed.at("tree"), &bed.at("built"), &Root { limit, ..DEBUG }, GO);
    assert!(within(1).unwrap_err().contains("over the limit"));
    assert!(bed.archives().is_empty());
    within(DEBUG.limit).unwrap().unwrap();
    put(&bed.at("tree/Cargo.lock"), &LOCK.replace("0123", "4567"));
    assert!(within(1).is_err());
    assert!(bed.archives().is_empty());
}

#[test]
fn without_a_lock_file_nothing_is_written_or_filled() {
    let bed = Bed::new();
    bed.store("built").unwrap().unwrap();
    let archives = bed.archives();
    fs::remove_file(bed.at("tree/Cargo.lock")).unwrap();
    assert_eq!(bed.store("built"), Ok(None));
    assert_eq!(bed.fill("target"), Ok(None));
    assert!(bed.untouched());
    assert_eq!(bed.archives(), archives);
}

#[test]
fn a_stop_at_any_point_leaves_no_part() {
    let bed = Bed::new();
    // enough that tar still runs when it is looked at
    put(&bed.at("built").join("debug/build").join("dep/d1/out/big"), &"0123456789abcdef".repeat(1 << 22));
    let calls = |run: &dyn Fn(&dyn Fn() -> bool) -> Answer, after: &dyn Fn()| {
        // stop at the first look, the second, and so on until one ends
        for at in 0.. {
            let seen = Cell::new(0);
            let done = run(&|| seen.replace(seen.get() + 1) >= at).unwrap();
            if done.is_some() {
                return at;
            }
            after();
        }
        unreachable!()
    };
    let store = |stop: &dyn Fn() -> bool| store(&bed.at("archive"), &bed.at("tree"), &bed.at("built"), &DEBUG, stop);
    assert!(calls(&store, &|| assert_eq!(bed.archives(), Vec::<String>::new())) > 3);
    // two roots: a stop in the second leaves nothing of the first
    bed.nested();
    bed.store_release().unwrap().unwrap();
    let fill = |stop: &dyn Fn() -> bool| bed.fill_both(1 << 40, stop);
    assert!(calls(&fill, &|| assert!(bed.untouched())) > 4);
    assert_eq!(bed.archives().len(), 1);
}

#[test]
fn cargo_takes_the_dependencies_and_compiles_the_changed_project() {
    let bed = Bed::new();
    let run = |cmd: &mut Command| {
        let out = cmd.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text}");
        text
    };
    let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    put(&bed.at("dep/Cargo.toml"), &package("dep"));
    put(&bed.at("dep/src/lib.rs"), "pub fn dep() -> &'static str { \"dep\" }\n");
    let git = |args: &[&str]| run(Command::new("git").arg("-C").arg(bed.at("dep")).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args));
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "dep"]);
    let project = |tree: &str, word: &str| {
        let manifest = format!("{}[dependencies]\ndep = {{ git = \"file://{}\" }}\nnear = {{ path = \"near\" }}\n", package("app"), bed.at("dep").display());
        put(&bed.at(tree).join("Cargo.toml"), &manifest);
        put(&bed.at(tree).join("near/Cargo.toml"), &package("near"));
        put(&bed.at(tree).join("near/src/lib.rs"), &format!("pub fn near() -> &'static str {{ \"near-{word}\" }}\n"));
        put(&bed.at(tree).join("src/main.rs"), &format!("fn main() {{ println!(\"{word} {{}} {{}}\", dep::dep(), near::near()); }}\n"));
    };
    let build = |tree: &str, target: &str| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut cmd = Command::new(cargo);
        cmd.arg("build").current_dir(bed.at(tree)).env("CARGO_HOME", bed.at("home")).env("CARGO_TARGET_DIR", bed.at(target));
        // cargo's offline mode also refuses a git dependency on this disk
        cmd.env_remove("CARGO_NET_OFFLINE");
        run(cmd.env_remove("RUSTC_WRAPPER").env_remove("CARGO_BUILD_BUILD_DIR").env("CARGO_TERM_COLOR", "never"))
    };
    let compiled = |text: &str, name: &str| text.contains(&format!("Compiling {name} v"));
    fs::remove_file(bed.at("tree/Cargo.lock")).unwrap();
    project("tree", "one");
    assert!(compiled(&build("tree", "first"), "dep"));
    if !bed.at("first").join("debug/build").join("dep").is_dir() {
        eprintln!("SKIPPED: this cargo does not keep its units in debug/build/PACKAGE/HASH");
        assert_eq!(bed.store("first"), Ok(None));
        return;
    }
    assert!(bed.store("first").unwrap().unwrap().contains("1 units"));
    project("copy", "two");
    fs::copy(bed.at("tree/Cargo.lock"), bed.at("copy/Cargo.lock")).unwrap();
    bed.fill("target").unwrap().unwrap();
    let text = build("copy", "target");
    assert!(!compiled(&text, "dep") && compiled(&text, "near") && compiled(&text, "app"), "{text}");
    assert_eq!(run(&mut Command::new(bed.at("target/debug/app"))), "two dep near-two\n");
}
