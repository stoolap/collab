use super::*;
use std::{cell::Cell, fs, path::Path};

const VERSION: Version = (500, 0, 0);
const OLDER: Version = (499, 0, 0);
const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const OTHER_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
const PREHASHED: &str = "RURGYWtlS2V5Ib8G/OdQnLqAtumxHOBZXr9mr9KaurhW7u5Ml0bLFBe+NBmH01Aaefks/AjG1RcnHW87sQ/hmj8npts6RqOmwQs=";
const COMMENT: &str = "collab-update-v1 stoolap/collab v500.0.0";

fn sums() -> String {
    [("unknown-linux-gnu", ".tar.gz"), ("apple-darwin", ".tar.gz"), ("pc-windows-msvc", ".zip")]
        .into_iter()
        .flat_map(|(os, ext)| ["aarch64", "x86_64"].map(|arch| format!("{SHA}  collab-{arch}-{os}{ext}\n")))
        .collect()
}

// Throwaway Ed25519 fixture. The signed archive bytes in these tests are `abc`.
fn signature(signature: &str, comment: &str, global: &str) -> String {
    format!("untrusted comment: test fixture\n{signature}\ntrusted comment: {comment}\n{global}\n")
}

fn valid_signature() -> String {
    signature(PREHASHED, COMMENT, "RBwpsCZxr5/6vDNjwexOcvMuD3+i2P8bJksfplNjMoFtIhJrlE81kby8dz2IzUTCJpqWJAoNcBAhMtYdRifjDg==")
}

#[test]
fn signed_updates_replace_only_the_verified_archive() {
    let valid = valid_signature();
    let older = signature(
        PREHASHED,
        "collab-update-v1 stoolap/collab v499.0.0",
        "mPmpV01lr9Dh3UdAlYSylA8oReVvFqpEik6pIASWimC4GSrNP/W1ptBZoOjEr7mYz2hSxPTykvt3ffDp0XY1CQ==",
    );
    let wrong_repo = signature(
        PREHASHED,
        "collab-update-v1 another/repo v500.0.0",
        "KQDY1rGiv670xEfyzXRk6KRGdKOHp5LUq0WcoSnPWTxnF0vxLAsjicAgSBPJsM3C4q7O2U1ard2MB5J7hVCCBg==",
    );
    let legacy = signature(
        "RWRGYWtlS2V5IZCF3zO57+ntTOQLzprQmoXVkqyeSq+8SdxRb5750xqpsL/pAjkvTDNYQke2k/U3dGLaMF+YI4J02U1jGuaszQ0=",
        COMMENT,
        "kVvNjIVtQKMAmXKbVkIMCiOon60OOYueI1CL6WxgWylNFFoUO5zB5wssCWwej28UyACs1+43M7qSTPy6bPbuAQ==",
    );
    let (other_arch, other_signature, other_global) = if target() == "aarch64-unknown-linux-gnu" {
        (
            "x86_64",
            "RURGYWtlS2V5ITx6Ci3rwF6n5WNTE6cAy/fCdE01UxAbuENxEhhnr6m5SXeRKwElKNSqY3KwLKEiPitxSh18fiEGy32ohEpeMgE=",
            "ecxg5hfQIS/3TPltud5/15P4wwzHjUgZcNs3Z8TG7MS8Durix4e6bqnI/eoD9Svl6bAYAc/LwqlvNgobvRlLCg==",
        )
    } else {
        (
            "aarch64",
            "RURGYWtlS2V5IWnKJywcthNwdbm54Ql+Hal5chDtpDpzI8Knnnj5mRMMqfL8z8X0bpatFrSVp+f2faj0ZG8hD6xTomQ1IvWW/Q8=",
            "/mBP2ZCqiZCcftOn6UmaiuMugIt/WDyJnEnlfWgRgZkQ6/Vpb3j7eeWne2BiiiZSDkhhNXqoWHkyn/SmO2AKBg==",
        )
    };
    let other_platform = signature(other_signature, COMMENT, other_global);
    let other_sums = format!("{SHA}  collab-{other_arch}-unknown-linux-gnu.tar.gz\n");
    let manifest = sums();
    let changed_manifest = manifest.replace(SHA, &"0".repeat(64));
    let keys = update_keys(&format!("{OTHER_KEY}\n{TEST_KEY}")).unwrap();
    let (archive_name, file) = archive();
    // The legacy and older fixtures are valid before the relevant policy check.
    let legacy_signature = minisign_verify::Signature::decode(&legacy).unwrap();
    assert!(keys[1].verify(manifest.as_bytes(), &legacy_signature, true).is_ok());
    assert!(signed_hash(&keys, manifest.as_bytes(), older.as_bytes(), OLDER, &archive_name).is_ok());

    for (v, floor, keys, sig, sums, bytes, expected) in [
        (VERSION, OLDER, keys.as_slice(), Some(&valid), &manifest, b"abc", ""),
        (VERSION, OLDER, &keys, None, &manifest, b"abc", "cannot download SHA256SUMS.minisig"),
        (VERSION, OLDER, &keys[..1], Some(&valid), &manifest, b"abc", "invalid or untrusted update signature"),
        (VERSION, OLDER, &keys, Some(&valid), &manifest, b"xbc", "archive SHA-256 mismatch"),
        (VERSION, OLDER, &keys, Some(&valid), &changed_manifest, b"abc", "invalid or untrusted update signature"),
        (VERSION, OLDER, &keys, Some(&other_platform), &other_sums, b"abc", "signed SHA256SUMS does not name"),
        (OLDER, VERSION, &keys, Some(&older), &manifest, b"abc", "refusing older release"),
        (VERSION, OLDER, &keys, Some(&older), &manifest, b"abc", "does not match the collab repository and release version"),
        (VERSION, OLDER, &keys, Some(&wrong_repo), &manifest, b"abc", "does not match the collab repository and release version"),
        (VERSION, OLDER, &keys, Some(&legacy), &manifest, b"abc", "invalid or untrusted update signature"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(file);
        fs::write(&exe, "installed").unwrap();
        let extracted = Cell::new(false);
        let run = |cmd: &mut Command, _| {
            let args: Vec<_> = cmd.get_args().collect();
            if cmd.get_program() == "tar" {
                extracted.set(true);
                let tmp = Path::new(args[3]);
                fs::write(tmp.join(file), "updated").unwrap();
                return Ok(Vec::new());
            }
            let url = args.last().unwrap().to_str().unwrap();
            match url.rsplit('/').next().unwrap() {
                "SHA256SUMS.minisig" => sig.map(|s| s.as_bytes().to_vec()).ok_or_else(|| "not found".into()),
                "SHA256SUMS" => Ok(sums.as_bytes().to_vec()),
                name => {
                    assert_eq!(name, archive_name);
                    fs::write(Path::new(args[args.len() - 2]), bytes).unwrap();
                    Ok(Vec::new())
                }
            }
        };
        let result = install_release(&exe, v, floor, keys, &|| false, run);
        if expected.is_empty() {
            assert_eq!(result, Ok(()));
            assert!(extracted.get());
            assert_eq!(fs::read_to_string(&exe).unwrap(), "updated");
        } else {
            let error = result.unwrap_err();
            assert!(error.contains(expected), "expected {expected:?}, got {error:?}");
            assert!(!extracted.get());
            assert_eq!(fs::read_to_string(&exe).unwrap(), "installed");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn a_linux_binary_passes_the_checks_of_an_update() {
    let (valid, manifest) = (valid_signature(), sums());
    let changed_manifest = manifest.replace(SHA, &"0".repeat(64));
    let keys = update_keys(&format!("{OTHER_KEY}\n{TEST_KEY}")).unwrap();
    for (v, arch, keys, sums, bytes, expected) in [
        (VERSION, "x86_64", keys.as_slice(), &manifest, Some(b"abc"), ""),
        (VERSION, "aarch64", &keys, &manifest, Some(b"abc"), ""),
        (VERSION, "riscv64", &keys, &manifest, Some(b"abc"), "no Linux build for riscv64"),
        (VERSION, "x86_64", &keys[..1], &manifest, Some(b"abc"), "invalid or untrusted update signature"),
        (VERSION, "x86_64", &keys, &changed_manifest, Some(b"abc"), "invalid or untrusted update signature"),
        (OLDER, "x86_64", &keys, &manifest, Some(b"abc"), "does not match the collab repository and release version"),
        (VERSION, "x86_64", &keys, &manifest, Some(b"xbc"), "archive SHA-256 mismatch"),
        (VERSION, "x86_64", &keys, &manifest, None, "not found"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let run = |cmd: &mut Command, _| {
            let args: Vec<_> = cmd.get_args().collect();
            if cmd.get_program() == "tar" {
                assert!(expected.is_empty(), "extracted an archive that fails: {expected}");
                fs::write(Path::new(args[3]).join("collab"), "linux").unwrap();
                return Ok(Vec::new());
            }
            let url = args.last().unwrap().to_str().unwrap();
            match url.strip_prefix(&format!("{REPO}/releases/download/v{}/", shown(v))).unwrap() {
                "SHA256SUMS.minisig" => Ok(valid.as_bytes().to_vec()),
                "SHA256SUMS" => Ok(sums.as_bytes().to_vec()),
                name => {
                    assert_eq!(name, format!("collab-{arch}-unknown-linux-gnu.tar.gz"));
                    fs::write(Path::new(args[args.len() - 2]), bytes.ok_or("not found")?).unwrap();
                    Ok(Vec::new())
                }
            }
        };
        let result = linux_binary_with(v, arch, dir.path(), keys, &|| false, run);
        let to = dir.path().join("collab");
        if expected.is_empty() {
            assert_eq!(result, Ok(to.clone()));
            assert_eq!(fs::read_to_string(&to).unwrap(), "linux");
            let again = linux_binary_with(v, arch, dir.path(), keys, &|| false, |_, _| panic!("a request for a file that is there"));
            assert!(again.unwrap_err().contains("already exists"));
            fs::remove_file(to).unwrap();
        } else {
            let error = result.unwrap_err();
            assert!(error.contains(expected), "expected {expected:?}, got {error:?}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn a_stop_ends_the_download_of_a_linux_binary() {
    let dir = tempfile::tempdir().unwrap();
    let partial = Cell::new(None);
    let stopped = || {
        let path: Option<std::path::PathBuf> = partial.take();
        let stop = path.as_ref().is_some_and(|path| path.exists());
        partial.set(path);
        stop
    };
    let start = Instant::now();
    let result = linux_binary_with(VERSION, "x86_64", dir.path(), &update_keys(TEST_KEY).unwrap(), &stopped, |cmd, timeout| {
        let args: Vec<_> = cmd.get_args().collect();
        match args.last().unwrap().to_str().unwrap().rsplit('/').next().unwrap() {
            "SHA256SUMS.minisig" => Ok(valid_signature().into_bytes()),
            "SHA256SUMS" => Ok(sums().into_bytes()),
            _ => {
                let path = args[args.len() - 2];
                partial.set(Some(path.into()));
                output(Command::new("/bin/sh").args(["-c", "printf partial > \"$0\"; exec sleep 10"]).arg(path), timeout, &stopped)
            }
        }
    });
    assert_eq!(result, Err("update cancelled".into()));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn the_image_has_what_the_desktop_relies_on() {
    let file = include_str!("../../docker/Dockerfile").replace("\r\n", "\n");
    let code: Vec<_> = file.lines().filter(|line| !line.starts_with('#')).collect();
    let code = code.join("\n").replace("\\\n", " ");
    let lines: Vec<_> = code.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|line| !line.is_empty()).collect();
    let run = lines.iter().find(|line| line.starts_with("RUN ")).unwrap();
    for step in [
        "git config --system gc.worktreePruneExpire never",
        "git config --system safe.directory '/work/*'",
        "groupadd -o -g \"$GID\" collab",
        "useradd -o -u \"$UID\" -g collab -m -d /home/collab -s /bin/bash collab",
    ] {
        assert!(run.split(" && ").any(|got| got == step), "no {step:?} in {run}");
    }
    let install = run.split(" && ").find(|step| step.starts_with("apt-get install ")).unwrap();
    assert!(install.split(' ').any(|package| package == "util-linux"), "no unshare in {install}");
    let rest: Vec<_> = lines.iter().filter(|line| *line != run).map(String::as_str).collect();
    assert_eq!(
        rest,
        [
            "FROM debian:trixie-slim",
            "ARG UID=1000",
            "ARG GID=1000",
            "COPY collab /usr/local/bin/collab",
            "ENV COLLAB_CONTAINER=1 LANG=C.UTF-8",
            "ENV PATH=$PATH:/home/collab/.local/bin:/home/collab/.cargo/bin",
            "USER collab",
            "WORKDIR /work",
            "CMD [\"/usr/local/bin/collab\", \"web\", \"serve\"]",
        ]
    );
}

#[test]
fn a_source_build_cannot_update_without_an_embedded_key() {
    assert!(update_keys("# No key\n").unwrap_err().contains("no collab update key"));
    assert!(update_keys("not a public key").unwrap_err().contains("invalid collab update key"));
}

#[cfg(unix)]
#[test]
fn interrupted_signed_update_child() {
    let Some(dir) = std::env::var_os("UPDATE_FIXTURE_DIR") else { return };
    let exe = Path::new(&dir).join("collab");
    let interrupt = crate::mcp::stdio::Interrupt::catch();
    let stopped = || interrupt.flag().load(std::sync::atomic::Ordering::Relaxed);
    let keys = update_keys(TEST_KEY).unwrap();
    let error = install_release(&exe, VERSION, OLDER, &keys, &stopped, |cmd, timeout| output_capped(cmd, timeout, &stopped, METADATA_LIMIT)).unwrap_err();
    eprintln!("{error}");
    std::process::exit(1);
}
#[cfg(unix)]
#[test]
fn ctrl_c_in_an_update_cleans_the_partial_download() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    struct UpdateChild(Child);

    impl Drop for UpdateChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("collab");
    fs::write(&bin, "installed").unwrap();
    fs::write(dir.path().join("SHA256SUMS"), sums()).unwrap();
    fs::write(dir.path().join("SHA256SUMS.minisig"), valid_signature()).unwrap();
    let ino = std::fs::metadata(&bin).unwrap().ino();
    let script = |name, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    script(
        "curl",
        r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
  case "$1" in
  -o) shift; printf partial > "$1"; echo $$ > partial-curl.pid; : > started
      tries=0
      while [ "$tries" -lt 200 ] && [ -d "$UPDATE_FIXTURE_DIR" ] && kill -0 "$UPDATE_FIXTURE_OWNER"; do
          tries=$((tries + 1))
          /bin/sleep 0.05
      done
      exit 1;;
  */SHA256SUMS|*/SHA256SUMS.minisig) exec /bin/cat "${1##*/}";;
  esac
  shift
done
exit 1
"#,
    );
    let stderr = dir.path().join("stderr");
    let mut child = UpdateChild(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "update::signed_tests::interrupted_signed_update_child", "--nocapture"])
            .env("PATH", dir.path())
            .env("UPDATE_FIXTURE_DIR", dir.path())
            .env("UPDATE_FIXTURE_OWNER", std::process::id().to_string())
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap(),
    );
    let child = &mut child.0;
    let stop = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("started").exists() && child.try_wait().unwrap().is_none() && Instant::now() < stop {
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = dir.path().join("started").exists();
    let staging = dir.path().join(format!(".collab-update-{}", child.id()));
    if child.try_wait().unwrap().is_none() {
        // SAFETY: the child is still ours; send the same signal as Ctrl+C.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
    }
    let stop = Instant::now() + Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() && Instant::now() < stop {
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = child.try_wait().unwrap();
    assert!(started && status.is_some_and(|status| !status.success()));
    assert!(!staging.exists(), "partial download left in {}", staging.display());
    assert_eq!(std::fs::metadata(&bin).unwrap().ino(), ino);
    assert!(std::fs::read_to_string(&stderr).unwrap().contains("update cancelled"));
    let curl = std::fs::read_to_string(dir.path().join("partial-curl.pid")).unwrap();
    let curl = curl.trim().parse::<libc::pid_t>().unwrap();
    // SAFETY: signal 0 only probes whether the fixture process still exists.
    assert_ne!(unsafe { libc::kill(curl, 0) }, 0, "fake curl {curl} still running");
}
