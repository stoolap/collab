use super::*;
use std::time::Duration;

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[test]
fn the_root_is_the_users_own_and_named_as_the_data_directory() {
    let base = tempfile::tempdir().unwrap();
    let root = root_in(base.path(), Path::new("/home/u/.collab/app/0123abcd")).unwrap();
    assert!(root.ends_with("app-0123abcd"), "{}", root.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let top = root.parent().unwrap();
        assert_eq!(fs::metadata(top).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
    }
    // again: the same directory
    assert_eq!(root_in(base.path(), Path::new("/home/u/.collab/app/0123abcd")).unwrap(), root);
}

#[cfg(unix)]
#[test]
fn a_link_or_an_open_directory_is_not_used() {
    use std::os::unix::fs::PermissionsExt;

    let base = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let uid = unsafe { libc::getuid() };
    let top = base.path().join(format!("collab-{uid}"));
    std::os::unix::fs::symlink(elsewhere.path(), &top).unwrap();
    let why = root_in(base.path(), Path::new("/d/app/1")).unwrap_err();
    assert!(why.ends_with("is not a directory"), "{why}");
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    fs::remove_file(&top).unwrap();
    fs::create_dir(&top).unwrap();
    fs::set_permissions(&top, fs::Permissions::from_mode(0o777)).unwrap();
    let why = root_in(base.path(), Path::new("/d/app/1")).unwrap_err();
    assert!(why.ends_with("is open to other users"), "{why}");
}

#[test]
fn entries_are_task_directories_and_each_members_rest() {
    let root = tempfile::tempdir().unwrap();
    let r = root.path();
    let task = task_dir(r, "ann", 12).unwrap();
    fs::write(task.join("a"), [0u8; 300]).unwrap();
    fs::write(r.join("ann/loose.log"), [0u8; 20]).unwrap();
    fs::create_dir_all(r.join("ann/notes")).unwrap();
    fs::write(r.join("ann/notes/n"), [0u8; 5]).unwrap();
    task_dir(r, "bob", 3).unwrap();
    // only the name task_dir writes is a task's: "01" and "+1" are bob's own
    task_dir(r, "bob", 1).unwrap();
    fs::create_dir_all(r.join("bob/01")).unwrap();
    fs::create_dir_all(r.join("bob/+1")).unwrap();
    assert!(remove(r, &r.join("bob/01")).is_err() && remove(r, &r.join("bob/+1")).is_err());
    let got: Vec<_> = entries(r).unwrap().into_iter().map(|e| (e.member, e.task)).collect();
    assert_eq!(got, [("ann".into(), None), ("ann".into(), Some(12)), ("bob".into(), None), ("bob".into(), Some(1)), ("bob".into(), Some(3))]);
    assert_eq!(size(&task, false, later(), || false), Some(300));
    // the rest leaves out the task directories
    assert_eq!(size(&r.join("ann"), true, later(), || false), Some(25));
    assert_eq!(size(&task, false, Instant::now(), || false), None);
    assert_eq!(size(&task, false, later(), || true), None);
}

#[cfg(unix)]
#[test]
fn remove_deletes_only_a_task_directory_and_never_through_a_link() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "x").unwrap();
    let r = root.path();
    let task = task_dir(r, "ann", 7).unwrap();
    std::os::unix::fs::symlink(outside.path(), task.join("link")).unwrap();
    // a link where a task directory would be
    fs::create_dir_all(r.join("bob")).unwrap();
    std::os::unix::fs::symlink(outside.path(), r.join("bob/8")).unwrap();
    assert!(remove(r, &r.join("bob/8")).is_err());
    assert!(remove(r, &r.join("ann")).is_err());
    assert!(remove(r, outside.path()).is_err());
    assert!(remove(r, &r.join("ann/7/../../ann")).is_err());
    remove(r, &task).unwrap();
    assert!(!task.exists());
    assert!(outside.path().join("keep").exists());
}

#[cfg(unix)]
#[test]
fn a_link_at_the_group_or_member_level_is_never_used_nor_deleted_through() {
    use std::os::unix::fs::symlink;

    let base = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir(outside.path().join("9")).unwrap();
    fs::write(outside.path().join("9/keep"), "x").unwrap();
    let kept = || assert!(outside.path().join("9/keep").exists());
    // the group's directory
    let top = own(base.path()).unwrap();
    symlink(outside.path(), top.join("app-1")).unwrap();
    let why = root_in(base.path(), Path::new("/d/app/1")).unwrap_err();
    assert!(why.ends_with("app-1 is not a directory"), "{why}");
    // a member's directory
    let root = root_in(base.path(), Path::new("/d/app/2")).unwrap();
    symlink(outside.path(), root.join("ann")).unwrap();
    assert!(member_dir(&root, "ann").is_err());
    assert!(task_dir(&root, "ann", 9).is_err());
    assert!(remove(&root, &root.join("ann/9")).unwrap_err().ends_with("ann is not a directory"));
    kept();
    // the root itself
    let link = base.path().join("root");
    symlink(outside.path(), &link).unwrap();
    assert!(remove(&link, &link.join("9")).is_err());
    fs::create_dir(outside.path().join("ann")).unwrap();
    fs::create_dir(outside.path().join("ann/9")).unwrap();
    assert!(remove(&link, &link.join("ann/9")).unwrap_err().ends_with("root is not a directory"));
    assert!(outside.path().join("ann/9").exists());
    kept();
    // a name that is not one level
    assert!(task_dir(&root, "../x", 1).is_err());
    assert!(member_dir(&root, ".").is_err());
}

#[cfg(unix)]
#[test]
fn a_member_build_behind_a_link_is_not_listed() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("target")).unwrap();
    fs::create_dir_all(root.path().join("ann/target")).unwrap();
    // a member's directory that is a link, and a target that is one
    symlink(outside.path(), root.path().join("bob")).unwrap();
    fs::create_dir(root.path().join("cid")).unwrap();
    symlink(outside.path().join("target"), root.path().join("cid/main-target")).unwrap();
    assert_eq!(member_builds(root.path()), vec![("ann".to_owned(), root.path().join("ann/target"))]);
}

#[test]
fn the_bench_cache_is_not_a_member_build() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".bench/target")).unwrap();
    fs::create_dir_all(root.path().join("bench/target")).unwrap();
    assert_eq!(member_builds(root.path()), vec![("bench".to_owned(), root.path().join("bench/target"))]);
}

#[test]
fn builds_go_under_the_base_the_person_set_and_stay_in_the_data_without_a_usable_one() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let fallback = data.join("check-target");
    // no setting, or an empty one: today's place
    assert!(build_root(data).is_none());
    assert_eq!(check_build(data), fallback);
    fs::write(data.join(BUILD_FILE), "\n").unwrap();
    assert!(build_root(data).is_none());
    // a file that cannot be read (not UTF-8), or no file: the reason, and the data
    fs::write(data.join(BUILD_FILE), b"/tmp\xff\n").unwrap();
    assert_eq!(build_root(data).unwrap().unwrap_err(), "cannot read build-dir: it is no UTF-8 file");
    assert_eq!(check_build(data), fallback);
    // a file that cannot be opened: the system's reason
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(data.join(BUILD_FILE), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(data.join(BUILD_FILE)).is_err() {
            let why = build_root(data).unwrap().unwrap_err();
            assert!(why.starts_with("cannot read build-dir: Permission denied"), "{why}");
        }
    }
    fs::remove_file(data.join(BUILD_FILE)).unwrap();
    fs::create_dir(data.join(BUILD_FILE)).unwrap();
    assert_eq!(build_root(data).unwrap().unwrap_err(), "build-dir is not a file");
    assert_eq!(check_build(data), fallback);
    fs::remove_dir(data.join(BUILD_FILE)).unwrap();
    // a FIFO with no writer: refused at once, never a read that waits
    #[cfg(unix)]
    {
        let fifo = std::ffi::CString::new(data.join(BUILD_FILE).to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let d = data.to_owned();
        std::thread::spawn(move || tx.send(build_root(&d)));
        let why = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("build_root waited on a FIFO");
        assert_eq!(why.unwrap().unwrap_err(), "build-dir is not a file");
        fs::remove_file(data.join(BUILD_FILE)).unwrap();
    }
    // a relative path, or a base that is not there: the reason, and the data
    fs::write(data.join(BUILD_FILE), "tmp\n").unwrap();
    assert!(build_root(data).unwrap().unwrap_err().contains("not an absolute path"));
    assert_eq!(check_build(data), fallback);
    let base = tempfile::tempdir().unwrap();
    let gone = base.path().join("gone");
    fs::write(data.join(BUILD_FILE), gone.to_str().unwrap()).unwrap();
    assert!(build_root(data).unwrap().unwrap_err().contains("not a directory"));
    assert_eq!(check_build(data), fallback);
    // a usable base: the group's directory there, as the scratch's
    fs::write(data.join(BUILD_FILE), format!("{}\n", base.path().display())).unwrap();
    let root = build_root(data).unwrap().unwrap();
    assert_eq!(root, root_in(base.path(), data).unwrap());
    assert_eq!(check_build(data), root.join("check-target"));
    assert!(!fallback.exists());
    // the group's directory emptied away (a reboot clears a memory disk): made again
    fs::remove_dir_all(root.parent().unwrap()).unwrap();
    assert_eq!(check_build(data), root.join("check-target"));
    assert!(root.is_dir());
    // the base deleted later (a reboot empties /tmp's directory): the data again
    drop(base);
    assert_eq!(check_build(data), fallback);
}

#[cfg(any(unix, windows))]
#[test]
fn free_bytes_reads_the_filesystem_of_the_nearest_directory_there() {
    let dir = tempfile::tempdir().unwrap();
    let here = free_bytes(dir.path()).unwrap();
    assert!(here > 0);
    assert!(free_bytes(&dir.path().join("not/made/yet")).is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn the_quota_of_a_fifo_with_no_writer_is_none_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("check-target");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: name is a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(quota_left(&fifo)).unwrap());
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(None));
}

#[test]
fn a_full_quota_leaves_nothing_free_and_an_unread_one_leaves_the_disks_free_bytes() {
    let space = |bytes, quota_limited| Some(FreeSpace { bytes, quota_limited });
    // The disk has space for three clean builds, but the quota is used up.
    let limited = free_of(Some(8 << 30), Some(0));
    assert_eq!(limited, space(0, true));
    assert!(!low_space(8 << 30));
    assert!(low_space(limited.unwrap().bytes));
    assert_eq!(free_of(Some(1 << 30), Some(6 << 30)), space(1 << 30, false));
    // no quota read: the disk's free bytes
    assert_eq!(free_of(Some(6 << 30), None), space(6 << 30, false));
    assert_eq!(free_of(None, Some(2 << 30)), space(2 << 30, true));
    assert_eq!(free_of(None, None), None);
}

#[test]
fn scratch_reports_the_largest_project_first_and_labels_a_stopped_measurement() {
    let shared = tempfile::tempdir().unwrap();
    let projects: Vec<_> = ["one", "two"].iter().map(|name| shared.path().join(name)).collect();
    for (i, root) in projects.iter().enumerate() {
        fs::create_dir(root).unwrap();
        fs::write(root.join("data"), vec![0; i + 1]).unwrap();
    }
    let until = Instant::now() + std::time::Duration::from_secs(5);
    assert_eq!(project_sizes(projects.clone(), false, until, || true), "Scratch use by project:\n- \"one\": not measured\n- \"two\": not measured");
    let empty = shared.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let mut projects = projects;
    projects.push(empty.clone());
    let sizes = "Scratch use by project:\n- \"two\": 2 B\n- \"one\": 1 B";
    assert_eq!(project_sizes(projects.clone(), true, until, || false), format!("{sizes}\n- \"empty\": 0 B"));
    assert_eq!(project_sizes(projects, false, until, || false), sizes);
    assert_eq!(project_sizes(vec![empty], false, until, || false), "No project uses scratch space.");
}

#[test]
fn bytes_read_as_people_write_them() {
    assert_eq!([bytes(0), bytes(999), bytes(1500), bytes(3_200_000_000), bytes(42_000_000)], ["0 B", "999 B", "1.5 KB", "3.2 GB", "42 MB"]);
}
