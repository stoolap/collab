use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf, absolute};
use std::process::Command;
use std::{env, fs, io};

#[path = "src/tui/web_inputs.rs"]
mod web_inputs;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=web/src/tsp/role-prefixes.txt");
    let mut prefixes = include_str!("web/src/tsp/role-prefixes.txt").lines();
    let (Some(tern), Some(web), None) = (prefixes.next(), prefixes.next(), prefixes.next()) else {
        return Err(io::Error::other("Expected one Tern role prefix and one Web role prefix.").into());
    };
    println!("cargo:rustc-env=COLLAB_TERN_ROLE_PREFIX={tern}");
    println!("cargo:rustc-env=COLLAB_WEB_ROLE_PREFIX={web}");
    if env::var_os("CARGO_FEATURE_EMBEDDED_WEB").is_none() {
        if matches!(env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("linux" | "macos")) {
            println!("cargo:rerun-if-changed={}", web_inputs::SOURCE);
            for path in web_inputs::FILES {
                println!("cargo:rerun-if-changed={path}");
            }
            match web_input_identity() {
                Ok(identity) => println!("cargo:rustc-env=COLLAB_WEB_RUST_INPUTS={identity}"),
                Err(error) => {
                    println!("cargo:warning=Cannot identify the Web package inputs: {error}");
                    println!("cargo:rustc-env=COLLAB_WEB_RUST_INPUTS=");
                }
            }
        }
        return Ok(());
    }
    println!("cargo:rerun-if-env-changed=COLLAB_WEB_PACKAGE");
    let package = env::var_os("COLLAB_WEB_PACKAGE").ok_or_else(|| io::Error::other("Set COLLAB_WEB_PACKAGE to the directory produced by web/build.sh."))?;
    let package = absolute(package)?;
    let manifest = package.join("SHA256SUMS");
    let mut source = format!("const MANIFEST: &[u8] = {};\nconst FILES: &[(&str, &[u8])] = &[\n", include(&manifest)?);
    for line in fs::read_to_string(manifest)?.lines() {
        let path = line.split_once("  ").map_or("", |(_, path)| path);
        let asset = path.strip_prefix("assets/").is_some_and(|file| {
            !file.is_empty() && !file.starts_with('.') && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
        if !asset && !matches!(path, "live.html" | "licenses.txt") {
            return Err(io::Error::other("Invalid path in the web package manifest.").into());
        }
        writeln!(source, "    ({path:?}, {}),", include(&package.join(path))?)?;
    }
    source.push_str("];\n");
    fs::write(Path::new(&env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR.")?).join("web_assets.rs"), source)?;
    Ok(())
}

fn web_input_identity() -> io::Result<String> {
    let mut paths: Vec<PathBuf> = web_inputs::FILES.iter().map(PathBuf::from).collect();
    collect_source(Path::new(web_inputs::SOURCE), &mut paths)?;
    let paths: Vec<_> =
        paths.iter().map(|path| path.to_str().ok_or_else(|| io::Error::other("Expected a UTF-8 Rust input path."))).collect::<Result<_, _>>()?;
    let output = Command::new("git")
        .args(["hash-object", "--no-filters", "--"])
        .args(&paths)
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Git could not read the Rust inputs."));
    }
    let output = String::from_utf8_lossy(&output.stdout);
    if output.lines().count() != paths.len() {
        return Err(io::Error::other("Git did not identify every Rust input."));
    }
    Ok(web_inputs::identity(paths.into_iter().zip(output.lines())))
}

fn collect_source(dir: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_source(&path, paths)?;
        } else if kind.is_file() {
            if path != Path::new(web_inputs::LOGO) {
                paths.push(path);
            }
        } else {
            return Err(io::Error::other("Expected a regular file or directory in src."));
        }
    }
    Ok(())
}

fn include(path: &Path) -> io::Result<String> {
    let path = path.to_str().ok_or_else(|| io::Error::other("Web package path must be UTF-8."))?;
    println!("cargo:rerun-if-changed={path}");
    Ok(format!("include_bytes!({path:?})"))
}
